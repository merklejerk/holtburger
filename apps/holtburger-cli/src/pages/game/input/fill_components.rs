//! TUI-local grammar for the component restocking command.

use crate::component_restock::{ComponentRequest, ComponentSelector};
use holtburger_content::spells::SpellComponentCategory;
use holtburger_core::client::vendor_transaction::VendorFillOptions;

pub(super) const FILL_COMPONENTS_USAGE: &str = "Usage: /fillcomps [category] [pyreal budget], list [search], set <name or #WCID> <quantity>, or clear.";

#[derive(Debug, PartialEq, Eq)]
pub(super) enum FillComponentsCommand {
    Fill(VendorFillOptions),
    List(Option<String>),
    Set {
        selector: ComponentSelector,
        quantity: u32,
    },
    Clear,
}

pub(super) fn parse_fill_components(
    text: &str,
) -> Result<Option<FillComponentsCommand>, &'static str> {
    let mut tokens = text.split_whitespace();
    let Some(command) = tokens.next() else {
        return Ok(None);
    };
    if !command.eq_ignore_ascii_case("/fillcomps") && !command.eq_ignore_ascii_case("@fillcomps") {
        return Ok(None);
    }

    let first = tokens.next().map(str::to_ascii_lowercase);
    match first.as_deref() {
        Some("list") => {
            let search = tokens.collect::<Vec<_>>().join(" ");
            return Ok(Some(FillComponentsCommand::List(
                (!search.is_empty()).then_some(search),
            )));
        }
        Some("set") => {
            let words = tokens.collect::<Vec<_>>();
            let Some((quantity, name)) = words.split_last() else {
                return Err(FILL_COMPONENTS_USAGE);
            };
            if name.is_empty() {
                return Err(FILL_COMPONENTS_USAGE);
            }
            let quantity = quantity
                .parse::<u32>()
                .map_err(|_| "Enter a nonnegative whole number for the component target.")?;
            let input = name.join(" ");
            let selector = if let Some(wcid) = input.strip_prefix('#') {
                ComponentSelector::Wcid(
                    wcid.parse::<u32>()
                        .ok()
                        .filter(|&id| id != 0)
                        .ok_or("Use # followed by a positive decimal item template ID.")?,
                )
            } else {
                ComponentSelector::Name(input)
            };
            return Ok(Some(FillComponentsCommand::Set { selector, quantity }));
        }
        _ => {}
    }

    let second = tokens.next();
    if tokens.next().is_some() {
        return Err(FILL_COMPONENTS_USAGE);
    }

    let (category, budget) = match (first.as_deref(), second) {
        (None, None) => (None, None),
        (Some("clear"), None) => return Ok(Some(FillComponentsCommand::Clear)),
        (Some(first), second) => match category(first) {
            Some(category) => (Some(category), second),
            None if second.is_none() => (None, Some(first)),
            None => return Err(FILL_COMPONENTS_USAGE),
        },
        (None, Some(_)) => unreachable!("a second token requires a first token"),
    };
    let budget = budget
        .map(|value| {
            if !value.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(FILL_COMPONENTS_USAGE);
            }
            value
                .parse::<u32>()
                .ok()
                .filter(|&budget| budget != 0)
                .ok_or("The Fill Components budget must be a positive pyreal amount.")
        })
        .transpose()?;
    Ok(Some(FillComponentsCommand::Fill(VendorFillOptions {
        category,
        budget,
    })))
}

fn category(token: &str) -> Option<SpellComponentCategory> {
    use SpellComponentCategory::*;
    Some(match token {
        "scarab" | "scarabs" => Scarab,
        "herb" | "herbs" => Herb,
        "powder" | "powders" | "powderedgem" | "powderedgems" => Powder,
        "potion" | "potions" | "alchemicalsubstance" | "alchemicalsubstances" => Potion,
        "talisman" | "talismans" => Talisman,
        "taper" | "tapers" => Taper,
        "pea" | "peas" => Pea,
        _ => return None,
    })
}

impl super::GameState {
    pub(super) fn handle_fill_components_command(
        &mut self,
        text: &str,
    ) -> Option<crate::types::UpdateResult> {
        use crate::types::ChatMessageTags;

        let command = match parse_fill_components(text) {
            Ok(None) => return None,
            Ok(Some(command)) => Ok(command),
            Err(error) => Err(error),
        };
        let mut result = self.finish_input_command_submission(text).with_redraw(true);
        match command.and_then(|command| {
            let character = self
                .data
                .player_guid
                .ok_or("Component targets require an active character.")?;
            match command {
                FillComponentsCommand::List(search) => {
                    Ok(ComponentRequest::List { character, search })
                }
                FillComponentsCommand::Set { selector, quantity } => {
                    Ok(self.request_component_edit(character, selector, quantity))
                }
                FillComponentsCommand::Clear => Ok(self.request_component_clear(character)),
                FillComponentsCommand::Fill(options) => {
                    self.request_component_fill(character, options)
                }
            }
        }) {
            Ok(request) => result.component_requests.push(request),
            Err(error) => self.chat.log(ChatMessageTags::error(), error.into()),
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_target_search_and_multiword_edits() {
        assert_eq!(
            parse_fill_components("/fillcomps list"),
            Ok(Some(FillComponentsCommand::List(None)))
        );
        assert_eq!(
            parse_fill_components("@FillComps list Iron  Scarab"),
            Ok(Some(FillComponentsCommand::List(Some(
                "Iron Scarab".into()
            ))))
        );
        assert_eq!(
            parse_fill_components("/fillcomps set Iron Scarab 200"),
            Ok(Some(FillComponentsCommand::Set {
                selector: ComponentSelector::Name("Iron Scarab".into()),
                quantity: 200,
            }))
        );
        assert_eq!(
            parse_fill_components("/fillcomps set #689 0"),
            Ok(Some(FillComponentsCommand::Set {
                selector: ComponentSelector::Wcid(689),
                quantity: 0,
            }))
        );
        for input in [
            "/fillcomps set",
            "/fillcomps set 2",
            "/fillcomps set #0 2",
            "/fillcomps set Iron Scarab -1",
        ] {
            assert!(parse_fill_components(input).is_err());
        }
    }

    #[tokio::test]
    async fn fuzzy_target_edits_use_the_confirmed_template_without_a_vendor() {
        use crate::component_restock::ComponentReply;
        use crate::types::AppUiAction;
        use holtburger_common::Guid;
        use holtburger_common::position::WorldPosition;
        use holtburger_common::properties::{
            InventoryEntryKind, PropertyInt, WorldObjectPropertyAccessorsMut as _,
        };
        use holtburger_content::spells::{ComponentDefinition, SpellComponentCatalog};
        use holtburger_core::ClientRuntime;
        use holtburger_protocol::messages::inventory::events::ViewContentsEventItem;
        use holtburger_protocol::messages::{
            GameEvent, GameEventMessage, GameMessage, ViewContentsEventData,
        };
        use holtburger_world::entity::Entity;
        use std::sync::Arc;

        const SCARAB: u32 = 689;
        let catalog: Arc<SpellComponentCatalog> = Arc::new(
            [
                (1, SCARAB, "Iron Scarab"),
                (2, 690, "Copper Scarab"),
                (3, 691, "Iron Scarab Pea"),
                (4, SCARAB, "Iron Scarab"),
            ]
            .into_iter()
            .map(|(id, wcid, name)| {
                (
                    id,
                    ComponentDefinition {
                        wcid: Some(wcid),
                        name: name.into(),
                        icon: 0,
                        category: None,
                    },
                )
            })
            .collect(),
        );
        let character = Guid(0x5000_0001);
        let mut client = ClientRuntime::synthetic_in_world("Test", None);
        client.seed_synthetic_player(character, "Player", WorldPosition::default());
        let world = client.world_mut();
        let stack = Guid(0x7000_0001);
        let mut item = Entity::new(stack, "Iron Scarab".into(), WorldPosition::default());
        item.wcid = Some(SCARAB);
        item.set_int_prop(PropertyInt::StackSize, 36);
        world.add_entity(item);
        world.handle_message(&GameMessage::GameEvent(Box::new(GameEventMessage {
            target: character,
            sequence: 0,
            event: GameEvent::ViewContents(Box::new(ViewContentsEventData {
                container: character,
                items: vec![ViewContentsEventItem {
                    guid: stack,
                    container_type: InventoryEntryKind::Item,
                }],
            })),
        })));
        let runtime = client.create_handle();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(client.run_synthetic(stopped));
        let mut state = super::super::GameState::new(character, "Player".into(), "Dereth".into());
        let issue = async |state: &mut super::super::GameState, text: &str| {
            let result = state.handle_prefixed_command(text);
            assert!(result.commands.is_empty());
            let [request]: [ComponentRequest; 1] = result.component_requests.try_into().unwrap();
            request.execute(&runtime, &catalog).await
        };
        let set = "/fillcomps set iron scarb 200";
        let list = "/fillcomps list iron scarb";
        let reply = issue(&mut state, set).await;
        assert!(matches!(reply, ComponentReply::ConfirmEdit { .. }));
        state.handle_component_reply(reply);
        let confirm = state.view.local_confirmation.as_ref().unwrap();
        assert!(confirm.text.contains(&format!("Iron Scarab (#{SCARAB})")));
        assert!(confirm.text.contains("200"));
        let canceled = state
            .handle_action(AppUiAction::DismissLocalConfirmation.into())
            .unwrap();
        assert!(canceled.component_requests.is_empty() && canceled.actions.is_empty());
        let ComponentReply::Targets { result, .. } = issue(&mut state, list).await else {
            panic!("expected a target listing");
        };
        let matches = result.unwrap();
        assert_eq!(
            matches,
            [
                format!("Iron Scarab (#{SCARAB}) — owned 36 / no saved target"),
                "Iron Scarab Pea (#691) — owned 0 / no saved target".into(),
            ],
        );

        let ambiguous = issue(&mut state, "/fillcomps set scarab 200").await;
        let ComponentReply::Targets { result, .. } = ambiguous else {
            panic!("expected candidates for the ambiguous name");
        };
        assert!(
            result
                .unwrap()
                .iter()
                .any(|line| line.contains("Copper Scarab"))
        );

        let reply = issue(&mut state, set).await;
        state.handle_component_reply(reply);
        let confirmed = state
            .handle_action(AppUiAction::ConfirmLocalConfirmation.into())
            .unwrap();
        let [action] = confirmed.actions.as_slice() else {
            panic!("expected the confirmed edit");
        };
        let result = state.handle_action(action.clone()).unwrap();
        let [request]: [ComponentRequest; 1] = result.component_requests.try_into().unwrap();
        let reply = request.execute(&runtime, &catalog).await;
        assert!(matches!(
            reply,
            ComponentReply::Targets { result: Ok(_), .. }
        ));
        let ComponentReply::Targets { result, .. } = issue(&mut state, "/fillcomps list").await
        else {
            panic!("expected a saved target");
        };
        assert_eq!(
            result.unwrap(),
            [format!("Iron Scarab (#{SCARAB}) — owned 36 / target 200")]
        );
        assert!(matches!(
            issue(&mut state, &format!("/fillcomps set #{SCARAB} 0")).await,
            ComponentReply::Targets { result: Ok(_), .. }
        ));
        let targets = runtime
            .read(|context| context.component_targets().unwrap())
            .await
            .unwrap();
        assert!(targets.targets.is_empty());
        assert!(matches!(
            issue(&mut state, "/fillcomps set IRON SCARAB 12").await,
            ComponentReply::Targets { result: Ok(_), .. }
        ));
        let targets = runtime
            .read(|context| context.component_targets().unwrap())
            .await
            .unwrap();
        assert_eq!(targets.targets, [(SCARAB, 12)]);

        let stale = issue(&mut state, set).await;
        assert!(matches!(stale, ComponentReply::ConfirmEdit { .. }));
        state.handle_view_event(holtburger_core::ClientViewEvent::VendorApproached {
            vendor: holtburger_world::vendor::VendorState {
                vendor_guid: Guid(0x6000_0001),
                items: vec![],
                buy_multiplier: 1.0,
                sell_multiplier: 1.0,
                merchandise_item_types: 0,
                value_limits: Default::default(),
                alternate_currency_wcid: 0,
                alternate_currency_amount: 0,
                alternate_currency_name: String::new(),
            },
        });
        state
            .request_component_fill(character, Default::default())
            .unwrap();
        state.handle_component_reply(stale);
        assert!(state.view.local_confirmation.is_none());

        shutdown.send(()).unwrap();
        task.await.unwrap();
    }

    #[test]
    fn handles_clear_locally_without_an_open_vendor() {
        use crate::component_restock::ComponentRequest;
        use holtburger_common::Guid;

        let character = Guid(1);
        let mut state = super::super::GameState::new(character, "Player".into(), "Dereth".into());
        let result = state.handle_prefixed_command("@FillComps clear");
        assert!(result.commands.is_empty());
        assert!(matches!(
            result.component_requests.as_slice(),
            [ComponentRequest::Clear { character: target }] if *target == character
        ));
        let failed = state.handle_prefixed_command("/fillcomps");
        assert!(failed.commands.is_empty());
        assert!(failed.component_requests.is_empty());
    }

    #[test]
    fn accepts_the_h3d_command_forms() {
        for (text, category, budget) in [
            ("/fillcomps", None, None),
            (
                "@FillComps Scarabs",
                Some(SpellComponentCategory::Scarab),
                None,
            ),
            ("/fillcomps 450", None, Some(450)),
            (
                "/fillcomps powderedgems 25",
                Some(SpellComponentCategory::Powder),
                Some(25),
            ),
        ] {
            assert_eq!(
                parse_fill_components(text),
                Ok(Some(FillComponentsCommand::Fill(VendorFillOptions {
                    category,
                    budget
                })))
            );
        }
        assert_eq!(
            parse_fill_components("/fillcomps clear"),
            Ok(Some(FillComponentsCommand::Clear))
        );
        assert_eq!(parse_fill_components("/fillcompsother"), Ok(None));
        for text in [
            "/fillcomps unknown",
            "/fillcomps tapers 0",
            "/fillcomps 10 tapers",
            "/fillcomps clear 50",
            "/fillcomps tapers 4294967296",
        ] {
            assert!(parse_fill_components(text).is_err());
        }
    }
}
