use super::inventory;
use super::*;
use crate::component_restock::{ComponentReply, ComponentRequest, ComponentSelector};
use holtburger_core::ClientLifecycleState;
use holtburger_core::client::trade::TradeRequest;
use holtburger_core::client::vendor_transaction::{
    VendorFillDetails, VendorFillOptions, VendorPreviewOutcome, VendorTradeOutcome,
    VendorTradeRequest,
};
use holtburger_world::vendor::{VendorDraft, VendorDraftQuote, VendorPurchase};
use std::convert::TryFrom;
use std::sync::Arc;

impl GameState {
    pub(crate) fn request_component_clear(&mut self, character: Guid) -> ComponentRequest {
        self.retire_component_fill();
        self.retire_component_edit();
        ComponentRequest::Clear { character }
    }

    pub(crate) fn request_component_edit(
        &mut self,
        character: Guid,
        selector: ComponentSelector,
        quantity: u32,
    ) -> ComponentRequest {
        self.retire_component_fill();
        self.retire_component_edit();
        let ticket = Arc::new(());
        self.runtime.component_edit_ticket = Some(Arc::clone(&ticket));
        ComponentRequest::Set {
            character,
            selector,
            quantity,
            ticket,
        }
    }

    fn retire_component_edit(&mut self) {
        self.runtime.component_edit_ticket = None;
        if self
            .view
            .local_confirmation
            .as_ref()
            .is_some_and(|confirmation| {
                matches!(confirmation.action, AppAction::ApplyComponentTarget { .. })
            })
        {
            self.view.local_confirmation = None;
        }
    }

    pub(crate) fn request_component_fill(
        &mut self,
        character: Guid,
        options: VendorFillOptions,
    ) -> Result<ComponentRequest, &'static str> {
        let vendor = self
            .view
            .vendor
            .as_ref()
            .ok_or("Fill Components requires an open vendor.")?
            .vendor_guid;
        self.retire_component_fill();
        self.retire_component_edit();
        let ticket = Arc::new(());
        self.runtime.pending_component_fill = Some(Arc::clone(&ticket));
        Ok(ComponentRequest::Preview {
            character,
            vendor,
            options,
            ticket,
        })
    }

    fn retire_component_fill(&mut self) {
        self.runtime.pending_component_fill = None;
        if self
            .view
            .local_confirmation
            .as_ref()
            .is_some_and(|confirmation| {
                matches!(confirmation.action, AppAction::SubmitComponentFill { .. })
            })
        {
            self.view.local_confirmation = None;
        }
    }

    fn component_shop_is_current(&self, character: Guid, vendor: Guid) -> bool {
        self.data.player_guid == Some(character)
            && self
                .view
                .vendor
                .as_ref()
                .is_some_and(|shop| shop.vendor_guid == vendor)
    }

    /// Apply a unicast reply after processing vendor and lifecycle events for this frame.
    pub fn handle_component_reply(&mut self, reply: ComponentReply) -> UpdateResult {
        match reply {
            ComponentReply::Targets {
                character,
                completed_edit,
                result,
            } if self.data.player_guid == Some(character) => {
                if self
                    .runtime
                    .component_edit_ticket
                    .as_ref()
                    .zip(completed_edit.as_ref())
                    .is_some_and(|(pending, completed)| Arc::ptr_eq(pending, completed))
                {
                    self.runtime.component_edit_ticket = None;
                }
                match result {
                    Ok(lines) => {
                        for line in lines {
                            self.chat.log(ChatMessageTags::system(), line);
                        }
                    }
                    Err(message) => self.chat.log(ChatMessageTags::error(), message),
                }
            }
            ComponentReply::ConfirmEdit {
                character,
                ticket,
                edit,
            } if self.data.player_guid == Some(character)
                && self
                    .runtime
                    .component_edit_ticket
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &ticket)) =>
            {
                self.runtime.component_edit_ticket = None;
                if self.view.local_confirmation.is_some() {
                    self.chat.log(
                        ChatMessageTags::warning(),
                        "Finish the open confirmation before editing component targets.".into(),
                    );
                } else {
                    self.view.local_confirmation = Some(crate::types::LocalConfirmation {
                        title: " Edit Component Target ".into(),
                        text: edit.confirmation_text(),
                        action: AppAction::ApplyComponentTarget { character, edit },
                    });
                }
            }
            ComponentReply::Preview {
                character,
                vendor,
                ticket,
                result,
            } if self
                .runtime
                .pending_component_fill
                .as_ref()
                .is_some_and(|pending| Arc::ptr_eq(pending, &ticket)) =>
            {
                self.runtime.pending_component_fill = None;
                if !self.component_shop_is_current(character, vendor) {
                    return UpdateResult::default();
                }
                match result {
                    Ok(VendorPreviewOutcome::Ready {
                        draft,
                        quote,
                        fill: Some(fill),
                    }) => self.review_component_fill(character, draft, quote, fill),
                    Ok(VendorPreviewOutcome::Ready { .. }) => self.chat.log(
                        ChatMessageTags::error(),
                        "The vendor returned a quote without fill details.".into(),
                    ),
                    Ok(VendorPreviewOutcome::Rejected { reason }) | Err(reason) => {
                        self.chat.log(ChatMessageTags::error(), reason)
                    }
                }
            }
            _ => return UpdateResult::default(),
        }
        UpdateResult::redraw()
    }
    fn review_component_fill(
        &mut self,
        character: Guid,
        draft: VendorDraft,
        quote: VendorDraftQuote,
        fill: VendorFillDetails,
    ) {
        let has_shortfalls = !fill.shortfalls.is_empty();
        if has_shortfalls {
            let shortfalls = fill
                .shortfalls
                .iter()
                .map(|entry| format!("{} {}", entry.quantity, entry.name))
                .collect::<Vec<_>>()
                .join(", ");
            self.chat.log(
                ChatMessageTags::warning(),
                format!("Still needed: {shortfalls}."),
            );
        }
        if fill.budget_reached {
            self.chat.log(
                ChatMessageTags::warning(),
                "The next component would exceed the pyreal budget.".into(),
            );
        }
        if draft.buys.is_empty() {
            if !has_shortfalls && !fill.budget_reached {
                self.chat.log(
                    ChatMessageTags::system(),
                    "No component purchases needed.".into(),
                );
            }
            return;
        }
        if !quote.affordable {
            self.chat.log(
                ChatMessageTags::warning(),
                "Not enough currency for the proposed restock.".into(),
            );
            return;
        }
        if self.view.local_confirmation.is_some() {
            self.chat.log(
                ChatMessageTags::warning(),
                "Finish the open confirmation before filling components.".into(),
            );
            return;
        }
        // The first currency in the quote is the vendor's purchase currency.
        let Some(currency) = quote.currencies.first() else {
            self.chat.log(
                ChatMessageTags::error(),
                "The restock quote is missing its purchase currency.".into(),
            );
            return;
        };
        let units: u64 = quote.buys.iter().map(|entry| u64::from(entry.amount)).sum();
        let total: u64 = quote.buys.iter().map(|entry| u64::from(entry.total)).sum();
        let notice = match (has_shortfalls, fill.budget_reached) {
            (true, true) => " Some targets are short, and the budget stopped the fill.",
            (true, false) => " Some targets could not be met.",
            (false, true) => " The budget stopped the fill.",
            (false, false) => "",
        };
        self.view.local_confirmation = Some(crate::types::LocalConfirmation {
            title: " Fill Components ".into(),
            text: format!(
                "Buy {units} spell components across {} offers for an estimated {total} {}?{notice}",
                quote.buys.len(),
                currency.name,
            ),
            action: AppAction::SubmitComponentFill { character, draft },
        });
    }
}

fn checked_vendor_amount(amount: u32, result: &mut UpdateResult) -> Option<i32> {
    match i32::try_from(amount) {
        Ok(amount) => Some(amount),
        Err(_) => {
            result.actions.push(AppAction::Log {
                chat_tags: ChatMessageTags::warning(),
                message: format!("Vendor amount {} is too large.", amount),
            });
            None
        }
    }
}

pub(super) fn reduce_action(state: &mut GameState, action: AppAction) -> UpdateResult {
    let mut result = UpdateResult::new();

    match action {
        AppAction::OpenTrade { guid } => {
            state.runtime.last_trade_initiation = Some((Instant::now(), guid));
            result
                .commands
                .push(ClientCommand::Trade(TradeRequest::Open { partner: guid }));
        }
        AppAction::AddToTrade { guid } => {
            if let Some(trade) = &state.data.trade {
                result
                    .commands
                    .push(ClientCommand::Trade(TradeRequest::Add {
                        partner: trade.partner_guid,
                        revision: trade.revision,
                        items: vec![guid],
                    }));
            }
        }
        AppAction::OpenShop { vendor } => {
            if state.data.trade.is_some() {
                result.actions.push(AppAction::Log {
                    chat_tags: ChatMessageTags::warning(),
                    message: "You are currently in a trade.".to_string(),
                });
            } else {
                state.runtime.last_trade_initiation = Some((Instant::now(), vendor));
                result.commands.push(ClientCommand::Use {
                    guid: vendor,
                    unrestricted: false,
                });
            }
        }
        AppAction::SellToVendor { vendor, item } => {
            result
                .commands
                .push(ClientCommand::VendorTrade(VendorTradeRequest {
                    sequence: 0,
                    draft: VendorDraft {
                        vendor,
                        buys: Vec::new(),
                        sells: vec![item],
                    },
                }));
        }
        AppAction::BuyFromVendor {
            vendor,
            item,
            amount,
        } => {
            let Some(_) = checked_vendor_amount(amount, &mut result) else {
                return result;
            };
            result
                .commands
                .push(ClientCommand::VendorTrade(VendorTradeRequest {
                    sequence: 0,
                    draft: VendorDraft {
                        vendor,
                        buys: vec![VendorPurchase { item, amount }],
                        sells: Vec::new(),
                    },
                }));
        }
        AppAction::AcceptTrade
        | AppAction::DeclineTrade
        | AppAction::ResetTrade
        | AppAction::ExitTrade => {
            if let Some(trade) = &state.data.trade {
                let partner = trade.partner_guid;
                let request = match action {
                    AppAction::AcceptTrade => TradeRequest::Accept {
                        partner,
                        revision: trade.revision,
                    },
                    AppAction::DeclineTrade => TradeRequest::Withdraw { partner },
                    AppAction::ResetTrade => TradeRequest::Reset { partner },
                    AppAction::ExitTrade => TradeRequest::Close { partner },
                    _ => unreachable!(),
                };
                result.commands.push(ClientCommand::Trade(request));
            }
        }
        AppAction::SubmitComponentFill { character, draft } => {
            if state.component_shop_is_current(character, draft.vendor) {
                result
                    .commands
                    .push(ClientCommand::VendorTrade(VendorTradeRequest {
                        sequence: 0,
                        draft,
                    }));
            }
        }
        AppAction::ApplyComponentTarget { character, edit } => {
            if state.data.player_guid == Some(character) {
                state.retire_component_fill();
                result
                    .component_requests
                    .push(ComponentRequest::Apply { character, edit });
            }
        }
        AppAction::ClearVendor => {
            state.retire_component_fill();
            state.view.vendor = None;
            result.request_redraw(RedrawPriority::Immediate);
        }
        _ => {}
    }

    result
}

pub(super) fn reduce_view_event(state: &mut GameState, event: &ClientViewEvent) -> UpdateResult {
    let mut result = UpdateResult::new();

    match event {
        ClientViewEvent::LifecycleChanged(lifecycle)
            if *lifecycle != ClientLifecycleState::InWorld =>
        {
            state.retire_component_fill();
            state.retire_component_edit();
        }
        ClientViewEvent::RuntimeBodiesReset { .. } | ClientViewEvent::ApplicationSnapshot(_) => {
            state.retire_component_fill();
            state.retire_component_edit();
        }
        ClientViewEvent::VendorApproached { vendor } => {
            state.retire_component_fill();
            if state.data.trade.is_some() {
                return result;
            }
            state.view.vendor = Some(vendor.clone());
            if let Some((last_time, target_guid)) = state.runtime.last_trade_initiation
                && target_guid == vendor.vendor_guid
                && last_time.elapsed() < std::time::Duration::from_secs(5)
            {
                result
                    .actions
                    .push(AppUiAction::SetDashboardActiveTab(DashboardTab::Trade).into());
            }
        }
        ClientViewEvent::VendorStateUpdated { vendor }
            if state.data.trade.is_none() && state.view.vendor.is_some() =>
        {
            // A refreshed offer can change the prices behind a pending restock quote.
            state.retire_component_fill();
            // Recovery and appraisal catalogs refresh an open shop without undoing dismissal.
            state.view.vendor = vendor.clone();
            if let ContextView::Assess(InspectTarget::VendorItem(guid)) = state.view.context_view {
                inventory::refresh_vendor_item_context_if_visible(state, guid);
                result.request_redraw(RedrawPriority::Immediate);
            }
        }
        ClientViewEvent::VendorTradeFinished(vendor_result) => {
            if let Some(issue) = &vendor_result.sale_issue {
                result.actions.push(AppAction::Log {
                    chat_tags: ChatMessageTags::warning(),
                    message: issue.clone(),
                });
            }
            if let VendorTradeOutcome::Failed { message, .. } = &vendor_result.outcome {
                result.actions.push(AppAction::Log {
                    chat_tags: ChatMessageTags::warning(),
                    message: message.clone(),
                });
            }
        }
        ClientViewEvent::TradeStateUpdated(snapshot) => {
            state.retire_component_fill();
            let trade = &snapshot.trade;
            let partner_guid = trade.as_ref().map(|t| t.partner_side.guid);
            state.view.vendor = None;
            state.data.trade = trade.clone();
            if let Some(p_guid) = partner_guid
                && let Some((last_time, target_guid)) = state.runtime.last_trade_initiation
                && target_guid == p_guid
                && last_time.elapsed() < std::time::Duration::from_secs(5)
            {
                result
                    .actions
                    .push(AppUiAction::SetDashboardActiveTab(DashboardTab::Trade).into());
            }
        }
        _ => {}
    }

    result
}
