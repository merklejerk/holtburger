//! App-local offer presentation without turning vendor stock into world entities.

use std::collections::BTreeMap;

use holtburger_common::Guid;
use holtburger_common::properties::WorldObjectExt;
use holtburger_content::spells::SpellComponentCatalog;
use holtburger_core::client::inventory::component_targets::ComponentTargets;
use holtburger_world::WorldState;
use holtburger_world::entity_facts::{EntityIconAppearance, EquipmentCantripState};
use holtburger_world::vendor::{VendorCategory, VendorState};
use serde::Serialize;

/// Price display preserves missing quote facts rather than inventing a zero price.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ClientVendorPrice {
    Quoted { amount: u32, quantity: u32 },
    Unavailable { reason: String },
}

/// Only facts consumed by the vendor catalog's cells, groups, and drag source.
#[derive(Debug, Clone, Serialize)]
pub struct ClientVendorOffer {
    /// Server offer identity, independent of an entity-mirror entry.
    pub guid: Guid,
    /// Template identity allows the currency line to reuse offer artwork.
    pub wcid: u32,
    /// Display name supplied by the offer description.
    pub name: String,
    /// Retail item type used for icon composition.
    pub item_type: Option<u32>,
    /// Shared vendor catalog section classification.
    pub category: VendorCategory,
    /// Whole described stack added by an ordinary queue gesture.
    pub stack_count: u32,
    /// Authoritative stack capacity determines whether queueing opens a quantity dialog.
    pub stackable: bool,
    /// Remaining stock; `None` means unlimited supply, not an infinite stack.
    pub supply: Option<u32>,
    /// Existing icon-composition inputs, reusable by the inventory artwork repository.
    pub icon: EntityIconAppearance,
    /// Whole offered-stack price for catalog rows and labels, using the draft quote rules.
    pub price: ClientVendorPrice,
    /// World-derived intrinsic equipment cantrip status; absent on non-equipment offers.
    pub equipment_cantrip: Option<EquipmentCantripState>,
}

/// Cold catalog snapshot; the frontend owns the draft and presentation lifetime.
#[derive(Debug, Clone, Serialize)]
pub struct ClientVendorSnapshot {
    /// Active interaction identity used to preserve drafts across stock refreshes.
    pub vendor: Guid,
    /// Complete flat catalog; categories are frontend presentation.
    pub offers: Vec<ClientVendorOffer>,
    /// Payment identity for catalog prices; balances arrive through draft evaluation.
    pub currency: ClientVendorCurrency,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClientVendorCurrency {
    /// Currency template identity used to find its HUD artwork.
    pub wcid: u32,
    /// Server-provided payment name retained for tooltips and accessibility.
    pub name: String,
}

/// The target editor's saved values and owned quantities at one runtime read.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ClientComponentTargets {
    targets: Vec<(u32, u32)>,
    stock: ClientComponentStock,
    max_target: u32,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ClientComponentStock {
    Ready { quantities: BTreeMap<u32, u32> },
    Unavailable { detail: String },
}

impl ClientComponentTargets {
    pub(crate) fn read(
        world: &WorldState,
        catalog: &SpellComponentCatalog,
        ComponentTargets {
            targets,
            max_target,
            ..
        }: ComponentTargets,
    ) -> Self {
        let templates = catalog
            .values()
            .filter_map(|entry| entry.wcid)
            .chain(targets.iter().map(|&(wcid, _)| wcid))
            .collect();
        let stock = match world.component_stock(&templates) {
            Ok(quantities) => ClientComponentStock::Ready { quantities },
            Err(detail) => ClientComponentStock::Unavailable { detail },
        };
        Self {
            targets,
            stock,
            max_target,
        }
    }
}

impl From<VendorState> for ClientVendorSnapshot {
    fn from(vendor: VendorState) -> Self {
        let offers = vendor
            .items
            .iter()
            .map(|item| ClientVendorOffer {
                guid: item.guid,
                wcid: item.wcid,
                name: item.name().to_owned(),
                item_type: item.item_type_int(),
                category: item.category(),
                stack_count: item.stack_size(),
                stackable: item.is_stackable(),
                supply: item.vendor_supply,
                icon: EntityIconAppearance::from_properties(item),
                price: match vendor.purchase_price(item, item.stack_size()) {
                    Ok(amount) => ClientVendorPrice::Quoted {
                        amount,
                        quantity: item.stack_size(),
                    },
                    Err(error) => ClientVendorPrice::Unavailable {
                        reason: error.to_string(),
                    },
                },
                equipment_cantrip: item.equipment_cantrip,
            })
            .collect();
        Self {
            vendor: vendor.vendor_guid,
            offers,
            currency: if vendor.alternate_currency_wcid == 0 {
                ClientVendorCurrency {
                    wcid: holtburger_world::currency::PYREAL_WCID,
                    name: "Pyreals".into(),
                }
            } else {
                ClientVendorCurrency {
                    wcid: vendor.alternate_currency_wcid,
                    name: vendor.alternate_currency_name,
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client_projection::project_client_event;
    use crate::host_event_sink::ClientEventSink;
    use crate::protocol::{ProtocolFrame, StdioEventSink};
    use holtburger_common::properties::{
        ItemType, PropertyInt, PropertyString, WorldObjectPropertyAccessorsMut,
    };
    use holtburger_core::client::vendor_transaction::{
        VendorPreviewOutcome, VendorTradeOutcome, VendorTradePhase, VendorTradeResult,
    };
    use holtburger_core::{BusyOperationKind, ClientViewEvent};
    use holtburger_protocol::messages::object::messages::description::PublicWeenieDescription;
    use holtburger_protocol::messages::trade::events::VendorItemEventData;
    use holtburger_world::vendor::{
        CoreVendorItem, VendorCurrencyQuote, VendorDraft, VendorDraftQuote, VendorLineQuote,
        VendorPurchase, VendorState, VendorValueLimits,
    };

    #[test]
    fn zero_count_nonstackable_offer_projects_one_purchasable_item() {
        let vendor = VendorState {
            vendor_guid: Guid(100),
            items: vec![CoreVendorItem::from_protocol(&VendorItemEventData {
                packed_stack_size: 0xff00_0000,
                description: PublicWeenieDescription {
                    guid: Guid(1000),
                    item_type: ItemType::GEM.bits(),
                    ..Default::default()
                },
            })],
            buy_multiplier: 1.0,
            sell_multiplier: 1.0,
            merchandise_item_types: ItemType::GEM.bits(),
            value_limits: VendorValueLimits::default(),
            alternate_currency_wcid: 0,
            alternate_currency_amount: 0,
            alternate_currency_name: String::new(),
        };
        let snapshot = ClientVendorSnapshot::from(vendor);
        let offer = &snapshot.offers[0];
        assert_eq!(offer.supply, Some(1));
        assert_eq!(offer.stack_count, 1);
        assert!(!offer.stackable);
        assert!(matches!(
            offer.price,
            ClientVendorPrice::Quoted {
                amount: 1,
                quantity: 1
            }
        ));
    }

    #[test]
    fn projected_vendor_events_match_the_browser_owner_fixture() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../src/client/fixtures/vendor-wire.json"))
                .unwrap();
        let mut item = CoreVendorItem {
            guid: Guid(1000),
            wcid: 42,
            ..Default::default()
        };
        item.properties
            .set_string_prop(PropertyString::Name, "Food".into());
        for (property, value) in [
            (PropertyInt::ItemType, ItemType::FOOD.bits() as i32),
            (PropertyInt::Value, 100),
            (PropertyInt::StackSize, 10),
            (PropertyInt::MaxStackSize, 100),
        ] {
            item.properties.set_int_prop(property, value);
        }
        let vendor = VendorState {
            vendor_guid: Guid(100),
            items: vec![item],
            buy_multiplier: 1.0,
            sell_multiplier: 1.0,
            merchandise_item_types: ItemType::FOOD.bits(),
            value_limits: VendorValueLimits::default(),
            alternate_currency_wcid: 999,
            alternate_currency_amount: 500,
            alternate_currency_name: "Tokens".into(),
        };
        let quote = VendorDraftQuote {
            buys: vec![VendorLineQuote {
                item: Guid(1000),
                amount: 10,
                total: 100,
                merge_key: Some(42),
            }],
            sells: vec![],
            currencies: vec![
                VendorCurrencyQuote {
                    wcid: 999,
                    name: "Tokens".into(),
                    current: 500,
                    projected: 400,
                },
                VendorCurrencyQuote {
                    wcid: 273,
                    name: "Pyreals".into(),
                    current: 3000,
                    projected: 3000,
                },
            ],
            affordable: true,
        };
        let preview = VendorPreviewOutcome::Ready {
            draft: VendorDraft {
                vendor: Guid(100),
                buys: vec![VendorPurchase {
                    item: Guid(1000),
                    amount: 10,
                }],
                sells: vec![],
            },
            quote,
            fill: None,
        };
        let crate::protocol::HostResponse::Json(reply) =
            crate::protocol::encode_json(preview).unwrap()
        else {
            panic!("expected a JSON preview reply");
        };
        assert_eq!(reply, fixture["preview"]);

        for (name, source) in [
            (
                "approached",
                ClientViewEvent::VendorApproached {
                    vendor: vendor.clone(),
                },
            ),
            (
                "snapshot",
                ClientViewEvent::VendorStateUpdated {
                    vendor: Some(vendor),
                },
            ),
            (
                "phase",
                ClientViewEvent::BusyStateUpdated {
                    busy: Some(BusyOperationKind::Buy),
                },
            ),
            (
                "failed",
                ClientViewEvent::VendorTradeFinished(VendorTradeResult {
                    sequence: 7,
                    vendor: Guid(100),
                    sold: vec![],
                    sale_issue: None,
                    outcome: VendorTradeOutcome::Failed {
                        phase: VendorTradePhase::Buying,
                        message: "Purchase refused".into(),
                    },
                }),
            ),
            (
                "closed",
                ClientViewEvent::VendorStateUpdated { vendor: None },
            ),
        ] {
            let projected =
                project_client_event(source).expect("vendor event must cross the host boundary");
            let (sender, receiver) = std::sync::mpsc::sync_channel(1);
            StdioEventSink::new(sender)
                .publish_client_event(projected)
                .unwrap();
            let ProtocolFrame::Event { event } = receiver.recv().unwrap() else {
                panic!("Expected event frame")
            };
            let expected = if name == "approached" {
                serde_json::json!({
                    "event": "client-vendor-approached",
                    "payload": fixture["snapshot"]["payload"],
                })
            } else {
                fixture[name].clone()
            };
            assert_eq!(serde_json::to_value(event).unwrap(), expected, "{name}");
        }
    }
}
