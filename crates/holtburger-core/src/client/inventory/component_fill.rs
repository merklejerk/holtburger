//! Plans a component top-up over the current vendor draft and inventory snapshot.

use std::{collections::BTreeMap, sync::Arc};

use holtburger_common::properties::WorldObjectExt;
use holtburger_content::spells::{SpellComponentCatalog, SpellComponentCategory};
use holtburger_world::{
    WorldState,
    vendor::{VendorDraft, VendorDraftQuote, VendorPurchase, VendorState},
};
use serde::{Deserialize, Serialize};

/// User-selected restrictions for a component fill.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VendorFillOptions {
    /// If set, fill only this retail category.
    pub category: Option<SpellComponentCategory>,
    /// Ceiling on the additional cost of this fill, in pyreals.
    pub budget: Option<u32>,
}

/// Fill options and the content definitions needed to apply them.
#[derive(Clone)]
pub struct VendorFill {
    /// Optional restrictions on what to add.
    pub options: VendorFillOptions,
    /// The shared catalog, including its WCID mapping and stable formula order.
    pub catalog: Arc<SpellComponentCatalog>,
}

impl std::fmt::Debug for VendorFill {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VendorFill")
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

/// Components that still need stock after the fill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentShortfall {
    /// Display name, or the item template ID if the definition is unresolved.
    pub name: String,
    /// Additional units needed to reach the target.
    pub quantity: u32,
}

/// The exact draft whose quote the frontend can accept as one update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VendorFillPreview {
    /// The base draft with available quantities added.
    pub draft: VendorDraft,
    /// Unavailable quantities for evaluated targets.
    pub shortfalls: Vec<ComponentShortfall>,
    /// The next component's purchase would have exceeded the additional budget.
    pub budget_reached: bool,
}

pub(super) fn plan_component_fill(
    world: &WorldState,
    mut draft: VendorDraft,
    fill: &VendorFill,
) -> Result<(VendorDraftQuote, VendorFillPreview), String> {
    let vendor = world
        .vendor
        .as_ref()
        .filter(|vendor| vendor.vendor_guid == draft.vendor)
        .ok_or("This vendor interaction is no longer available")?;
    if fill.options.budget == Some(0) {
        return Err("The pyreal budget must be positive".into());
    }
    if fill.options.budget.is_some() && vendor.alternate_currency_wcid != 0 {
        return Err("A pyreal budget requires a vendor that accepts pyreals".into());
    }

    let mut targets: BTreeMap<_, _> = world.player.desired_comps.iter().copied().collect();
    let mut selected = Vec::new();
    for entry in fill.catalog.values() {
        if let Some(wcid) = entry.wcid
            && let Some(quantity) = targets.remove(&wcid)
            && (fill.options.category.is_none() || fill.options.category == entry.category)
        {
            selected.push((wcid, quantity, entry.name.clone()));
        }
    }
    if fill.options.category.is_none() {
        selected.extend(
            targets
                .into_iter()
                .map(|(wcid, quantity)| (wcid, quantity, format!("Component {wcid}"))),
        );
    }
    let mut quote = world.quote_vendor_draft(&draft)?;
    let base_cost = buy_cost(&quote);
    let templates = selected.iter().map(|&(wcid, _, _)| wcid).collect();
    let mut stock = if selected.is_empty() {
        BTreeMap::new()
    } else {
        world.component_stock(&templates)?
    };
    for sale in &quote.sells {
        if let Some(wcid) = world.entities.get(sale.item).and_then(|item| item.wcid)
            && let Some(owned) = stock.get_mut(&wcid)
        {
            *owned = owned.saturating_sub(sale.amount);
        }
    }

    let mut shortfalls = Vec::new();
    let mut budget_reached = false;
    for (wcid, target, name) in selected {
        let owned = stock.get(&wcid).copied().unwrap_or_default();
        let mut candidate = draft.clone();
        let quantity = top_up(vendor, &mut candidate, wcid, target.saturating_sub(owned));
        if candidate != draft {
            let candidate_quote = world.quote_vendor_draft(&candidate)?;
            // RETAIL DIVERGENCE: Retail's between-component budget check can leave the last
            // addition above the requested cap. Enforce the cap on each candidate. The budget
            // affects only the player's draft, so authored stock and transaction rules agree.
            if fill
                .options
                .budget
                .is_some_and(|budget| buy_cost(&candidate_quote) > base_cost + u64::from(budget))
            {
                budget_reached = true;
                break;
            }
            draft = candidate;
            quote = candidate_quote;
        }
        if quantity != 0 {
            shortfalls.push(ComponentShortfall { name, quantity });
        }
    }
    Ok((
        quote,
        VendorFillPreview {
            draft,
            shortfalls,
            budget_reached,
        },
    ))
}

fn buy_cost(quote: &VendorDraftQuote) -> u64 {
    quote.buys.iter().map(|line| u64::from(line.total)).sum()
}

fn top_up(vendor: &VendorState, draft: &mut VendorDraft, wcid: u32, needed: u32) -> u32 {
    let mut offers: Vec<_> = vendor
        .items
        .iter()
        .filter(|offer| offer.wcid == wcid)
        .collect();
    offers.sort_by_key(|offer| (offer.vendor_supply.is_some(), offer.guid));
    let mut remaining = offers.iter().fold(needed, |remaining, offer| {
        if let Some(line) = draft.buys.iter().find(|line| line.item == offer.guid) {
            remaining.saturating_sub(line.amount)
        } else {
            remaining
        }
    });
    for offer in offers {
        if remaining == 0 {
            break;
        }
        let queued = draft.buys.iter_mut().find(|line| line.item == offer.guid);
        let amount = match offer.vendor_supply {
            Some(supply) if queued.is_none() => {
                let whole = offer.stack_size();
                if whole > remaining || whole > supply {
                    continue;
                }
                whole
            }
            Some(_) => continue,
            None => remaining,
        };
        if let Some(line) = queued {
            line.amount += amount;
        } else {
            draft.buys.push(VendorPurchase {
                item: offer.guid,
                amount,
            });
        }
        remaining -= amount;
    }
    remaining
}

#[cfg(test)]
mod tests {
    use super::*;
    use holtburger_common::{
        Guid,
        properties::{InventoryEntryKind, ItemType, PropertyInt, WorldObjectPropertyAccessorsMut},
    };
    use holtburger_content::spells::ComponentDefinition;
    use holtburger_protocol::messages::{
        GameEvent, GameEventMessage, GameMessage, PlayerDescriptionEventData,
    };
    use holtburger_world::{
        entity::Entity,
        vendor::{CoreVendorItem, VendorValueLimits},
    };

    const CHARACTER: Guid = Guid(1);
    const VENDOR: Guid = Guid(2);
    const OFFER: Guid = Guid(3);
    const FINITE: Guid = Guid(4);
    const SALE: Guid = Guid(5);
    const RETAINED: Guid = Guid(6);
    const SCARAB: u32 = 689;
    const TARGET: u32 = 10;

    fn offer(guid: Guid, supply: Option<u32>) -> CoreVendorItem {
        let mut offer = CoreVendorItem {
            guid,
            wcid: SCARAB,
            vendor_supply: supply,
            ..Default::default()
        };
        offer.set_int_prop(
            PropertyInt::ItemType,
            ItemType::SPELL_COMPONENTS.bits() as i32,
        );
        offer.set_int_prop(PropertyInt::MaxStackSize, 100);
        offer.set_int_prop(PropertyInt::StackSize, 2);
        offer.set_int_prop(PropertyInt::Value, 10);
        offer
    }

    fn fixture(budget: Option<u32>) -> (WorldState, VendorDraft, VendorFill) {
        let mut world = WorldState::synthetic();
        world.seed_local_player_entity(CHARACTER, "Buyer", Default::default());
        world.handle_message(&GameMessage::GameEvent(Box::new(GameEventMessage {
            target: CHARACTER,
            sequence: 0,
            event: GameEvent::PlayerDescription(Box::new(PlayerDescriptionEventData {
                guid: CHARACTER,
                sequence: 0,
                name: "Buyer".into(),
                wee_type: 1,
                pos: None,
                properties: Default::default(),
                positions: Default::default(),
                attributes: Default::default(),
                skills: Default::default(),
                enchantments: vec![],
                spells: Default::default(),
                has_health: true,
                options1: Default::default(),
                options2: Default::default(),
                shortcuts: vec![],
                hotbar_spells: vec![],
                desired_comps: vec![(SCARAB, TARGET)],
                spellbook_filters: 0,
                gameplay_options: vec![],
                inventory: vec![
                    (SALE, InventoryEntryKind::Item),
                    (RETAINED, InventoryEntryKind::Item),
                ],
                equipped_objects: vec![],
            })),
        })));
        world
            .player_entity_mut()
            .unwrap()
            .set_int_prop(PropertyInt::CoinValue, 1000);
        for (guid, quantity) in [(SALE, 3), (RETAINED, 2)] {
            let mut entity = Entity::new(guid, "Iron Scarab".into(), Default::default());
            entity.wcid = Some(SCARAB);
            entity.set_int_prop(PropertyInt::StackSize, quantity);
            entity.set_int_prop(
                PropertyInt::ItemType,
                ItemType::SPELL_COMPONENTS.bits() as i32,
            );
            entity.set_int_prop(PropertyInt::Value, quantity);
            world.add_entity(entity);
        }
        world.vendor = Some(VendorState {
            vendor_guid: VENDOR,
            items: vec![offer(FINITE, Some(2)), offer(OFFER, None)],
            buy_multiplier: 1.0,
            sell_multiplier: 1.0,
            merchandise_item_types: ItemType::SPELL_COMPONENTS.bits(),
            value_limits: VendorValueLimits::default(),
            alternate_currency_wcid: 0,
            alternate_currency_amount: 0,
            alternate_currency_name: String::new(),
        });
        let draft = VendorDraft {
            vendor: VENDOR,
            buys: vec![VendorPurchase {
                item: OFFER,
                amount: 1,
            }],
            sells: vec![SALE],
        };
        let fill = VendorFill {
            options: VendorFillOptions {
                category: Some(SpellComponentCategory::Scarab),
                budget,
            },
            catalog: Arc::new(
                [(
                    2,
                    ComponentDefinition {
                        wcid: Some(SCARAB),
                        name: "Iron Scarab".into(),
                        icon: 0,
                        category: Some(SpellComponentCategory::Scarab),
                    },
                )]
                .into(),
            ),
        };
        (world, draft, fill)
    }

    #[test]
    fn fills_net_shortfall_and_budgets_only_the_new_units() {
        let (world, original, mut fill) = fixture(Some(35));
        let (quote, result) = plan_component_fill(&world, original.clone(), &fill).unwrap();
        assert_eq!(result.draft.sells, original.sells);
        assert_eq!(
            result.draft.buys,
            vec![VendorPurchase {
                item: OFFER,
                amount: TARGET - 2
            }]
        );
        assert_eq!(buy_cost(&quote), 40);
        let (_, repeated) = plan_component_fill(&world, result.draft.clone(), &fill).unwrap();
        assert_eq!(repeated.draft, result.draft);
        fill.options.budget = Some(34);
        let (_, limited) = plan_component_fill(&world, original.clone(), &fill).unwrap();
        assert!(limited.budget_reached);
        assert_eq!(limited.draft, original);
    }

    #[test]
    fn finite_offers_are_queued_whole_and_report_the_remaining_deficit() {
        let (mut world, mut draft, fill) = fixture(None);
        draft.buys.clear();
        world
            .vendor
            .as_mut()
            .unwrap()
            .items
            .retain(|offer| offer.guid == FINITE);
        let (_, result) = plan_component_fill(&world, draft, &fill).unwrap();
        assert_eq!(
            result.draft.buys,
            vec![VendorPurchase {
                item: FINITE,
                amount: 2
            }]
        );
        assert_eq!(result.shortfalls[0].quantity, TARGET - 4);
    }
}
