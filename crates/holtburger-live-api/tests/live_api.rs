use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use holtburger_common::Guid;
use holtburger_common::math::Vector3;
use holtburger_common::position::WorldPosition;
use holtburger_common::properties::{
    EquipMask, ItemType, ObjectDescriptionFlag, PhysicsState, PropertyDataId, PropertyInstanceId,
    PropertyInt, PropertyString, WorldObjectPropertyAccessorsMut as _,
};
use holtburger_core::client::steering::{
    LocalNavigationOutcome, LocalSteeringGoal, LocalSteeringRequest,
};
use holtburger_core::client::types::ChatSpeaker;
use holtburger_core::{ClientRuntime, ClientViewEvent};
use holtburger_live_api::event_log::{EVENT_LOG_CAPACITY, EventLog};
use holtburger_live_api::hooks::{
    ApiErrorCode, ApiResult, ClientHudHook, ClientUiHook, DEFAULT_MARKER_TTL_MS, HudActionBar,
    HudActionBarCell, HudActionBarCellContent, HudAudioCue, HudBarsView, HudItemActionMode,
    HudLoadoutBinding, HudMarkerGeometry, HudMarkerView, HudMarkersUpsertRequest, HudMarkersView,
    HudPlayCueRequest, HudScreenshotRequest, HudSpellBar, HudSpellBarSlot, HudSpellBarTab,
    HudStatusPanel, HudToastRequest, HudWaypointInput, HudWaypointView, MAX_API_MARKERS,
    MAX_MARKER_LABEL_CHARS, MAX_STATUS_CONTENT_CHARS, ScreenshotView, UiPrintRequest,
    resolve_waypoint_input,
};
use holtburger_live_api::server::{LiveApiServerConfig, LiveApiServerHandle, start_server};
use holtburger_live_api::types::{
    ApiCommand, ApiEvent, ApiEventTopic, ApiPreviewRequest, ApiPreviewResponse, ApiQuery,
    ChatCommandSpec, CommandOutcome, CommandRequest, CommandResponse, EntityFilter,
    EquipmentBindingSpec, EventsPage, WaitPolicy, WaitUntil, WsClientFrame, WsServerFrame,
};
use holtburger_live_api::{LiveApiEngine, LiveApiEngineConfig};
use holtburger_protocol::messages::combat::CombatMode;
use holtburger_world::entity::Entity;
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::tempdir;
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

#[derive(Default)]
struct TestUiHook {
    selection: Mutex<Option<Guid>>,
    prints: Mutex<Vec<UiPrintRequest>>,
}

#[async_trait]
impl ClientUiHook for TestUiHook {
    async fn get_selection(&self) -> ApiResult<Option<Guid>> {
        Ok(*self.selection.lock().unwrap())
    }

    async fn set_selection(&self, guid: Option<Guid>) -> ApiResult<()> {
        *self.selection.lock().unwrap() = guid;
        Ok(())
    }

    async fn print(&self, req: UiPrintRequest) -> ApiResult<()> {
        self.prints.lock().unwrap().push(req);
        Ok(())
    }
}

#[derive(Default)]
struct TestHudHook {
    toasts: Mutex<Vec<HudToastRequest>>,
    markers: Mutex<Vec<HudMarkersUpsertRequest>>,
    waypoint: Mutex<Option<HudWaypointView>>,
    status: Mutex<Option<HudStatusPanel>>,
    bars: Mutex<HudBarsView>,
    chat_rules: Mutex<Vec<holtburger_live_api::HudChatRuleSpec>>,
    cues: Mutex<Vec<HudAudioCue>>,
}

#[async_trait]
impl ClientHudHook for TestHudHook {
    async fn toast(&self, req: HudToastRequest) -> ApiResult<()> {
        self.toasts.lock().unwrap().push(req);
        Ok(())
    }

    async fn get_markers(&self) -> ApiResult<HudMarkersView> {
        let mut active: Vec<HudMarkerView> = Vec::new();
        for batch in self.markers.lock().unwrap().iter() {
            for marker in &batch.markers {
                let render_scopes = match &marker.geometry {
                    HudMarkerGeometry::Ring { position, .. } => {
                        vec![if WorldPosition::is_indoor_cell_id(position.landblock_id) {
                            format!("0x{:08x}", position.landblock_id.0)
                        } else {
                            "outdoor".to_string()
                        }]
                    }
                    HudMarkerGeometry::Polyline { points, .. } => {
                        let mut unique = Vec::new();
                        for p in points {
                            let scope = if WorldPosition::is_indoor_cell_id(p.landblock_id) {
                                format!("0x{:08x}", p.landblock_id.0)
                            } else {
                                "outdoor".to_string()
                            };
                            if !unique.contains(&scope) {
                                unique.push(scope);
                            }
                        }
                        unique
                    }
                    HudMarkerGeometry::Entity { .. } => Vec::new(),
                };
                active.retain(|m| m.id != marker.id || m.namespace != marker.namespace);
                active.push(HudMarkerView {
                    id: marker.id.clone(),
                    namespace: marker.namespace.clone(),
                    color: marker.color,
                    ttl_ms: marker.ttl_ms,
                    remaining_ttl_ms: marker.ttl_ms,
                    render_scopes,
                    resident: false,
                    geometry: marker.geometry.clone(),
                });
            }
        }
        Ok(HudMarkersView {
            capacity: MAX_API_MARKERS,
            markers: active,
        })
    }

    async fn upsert_markers(&self, req: HudMarkersUpsertRequest) -> ApiResult<()> {
        self.markers.lock().unwrap().push(req);
        Ok(())
    }

    async fn clear_markers(&self, _namespace: Option<String>) -> ApiResult<()> {
        self.markers.lock().unwrap().clear();
        Ok(())
    }

    async fn get_waypoint(&self) -> ApiResult<Option<HudWaypointView>> {
        Ok(self.waypoint.lock().unwrap().clone())
    }

    async fn set_waypoint(
        &self,
        waypoint: Option<HudWaypointInput>,
    ) -> ApiResult<Option<HudWaypointView>> {
        let next = match waypoint {
            Some(input) => Some(resolve_waypoint_input(&input)?),
            None => None,
        };
        *self.waypoint.lock().unwrap() = next.clone();
        Ok(next)
    }

    async fn get_status(&self) -> ApiResult<Option<HudStatusPanel>> {
        Ok(self.status.lock().unwrap().clone())
    }

    async fn set_status(&self, status: Option<HudStatusPanel>) -> ApiResult<()> {
        *self.status.lock().unwrap() = status;
        Ok(())
    }

    async fn get_bars(&self) -> ApiResult<HudBarsView> {
        Ok(self.bars.lock().unwrap().clone())
    }

    async fn get_chat_rules(&self) -> ApiResult<holtburger_live_api::HudChatRulesView> {
        let rules = self
            .chat_rules
            .lock()
            .unwrap()
            .iter()
            .map(|rule| holtburger_live_api::HudChatRuleView {
                id: rule.id.clone(),
                namespace: rule.namespace.clone(),
                channels: rule.channels.clone(),
                matcher: rule.matcher.clone(),
                action: rule.action.clone(),
                ttl_ms: rule.ttl_ms,
                remaining_ttl_ms: rule.ttl_ms,
            })
            .collect();
        Ok(holtburger_live_api::HudChatRulesView {
            capacity: holtburger_live_api::MAX_API_CHAT_RULES,
            rules,
        })
    }

    async fn upsert_chat_rules(
        &self,
        req: holtburger_live_api::HudChatRulesUpsertRequest,
    ) -> ApiResult<()> {
        let mut guard = self.chat_rules.lock().unwrap();
        for rule in req.rules {
            guard.retain(|existing| existing.id != rule.id || existing.namespace != rule.namespace);
            guard.push(rule);
            while guard.len() > holtburger_live_api::MAX_API_CHAT_RULES {
                guard.remove(0);
            }
        }
        Ok(())
    }

    async fn clear_chat_rules(&self, namespace: Option<String>) -> ApiResult<()> {
        let mut guard = self.chat_rules.lock().unwrap();
        match namespace {
            None => guard.clear(),
            Some(ns) => guard.retain(|rule| rule.namespace.as_deref() != Some(ns.as_str())),
        }
        Ok(())
    }

    async fn play_cue(&self, req: HudPlayCueRequest) -> ApiResult<()> {
        self.cues.lock().unwrap().push(req.cue);
        Ok(())
    }

    async fn capture_screenshot(&self, req: HudScreenshotRequest) -> ApiResult<ScreenshotView> {
        let width = req.max_width.min(960);
        let height = (width * 9 / 16).max(1);
        Ok(ScreenshotView {
            content_type: "image/jpeg".into(),
            data_base64: "/9j/2Q==".into(),
            camera: Some(holtburger_live_api::ScreenshotCameraView {
                width,
                height,
                position: holtburger_live_api::WorldPoint {
                    landblock_id: Guid(0x8802_02ac),
                    coords: Vector3::new(224.0, -16.5, 2.25),
                },
                forward: Vector3::new(0.0, 1.0, 0.0),
                right: Vector3::new(1.0, 0.0, 0.0),
                up: Vector3::new(0.0, 0.0, 1.0),
                fov_y_deg: 60.0,
                aspect: 16.0 / 9.0,
                near: 0.1,
                far: 1500.0,
            }),
        })
    }
}

struct SyntheticFixture {
    handle: holtburger_core::ClientRuntimeHandle,
    event_tx: tokio::sync::broadcast::Sender<ClientViewEvent>,
    shutdown_tx: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for SyntheticFixture {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        self.task.abort();
    }
}

fn spawn_synthetic_client() -> SyntheticFixture {
    spawn_synthetic_client_with(|_| {})
}

fn spawn_synthetic_client_with(prepare: impl FnOnce(&mut ClientRuntime)) -> SyntheticFixture {
    let mut client = ClientRuntime::synthetic_in_world("test_account", Some("Coldeve".into()));
    let player_guid = Guid(0x5000_0001);
    let mob_guid = Guid(0x8000_0042);

    {
        let world = client.world_mut();
        world.player.guid = player_guid;
        let mut player = Entity::new(player_guid, "TestBot".into(), WorldPosition::default());
        player.flags = ObjectDescriptionFlag::PLAYER | ObjectDescriptionFlag::ATTACKABLE;
        player
            .properties
            .ints
            .insert(PropertyInt::ItemType, ItemType::CREATURE.bits() as i32);
        world.entities.insert(player);

        let mut mob = Entity::new(
            mob_guid,
            "Drudge Skulker".into(),
            WorldPosition {
                landblock_id: Guid(0),
                coords: Vector3 {
                    x: 4.0,
                    y: 0.0,
                    z: 0.0,
                },
                rotation: Default::default(),
            },
        );
        mob.wcid = Some(192);
        mob.flags = ObjectDescriptionFlag::ATTACKABLE;
        mob.properties
            .ints
            .insert(PropertyInt::ItemType, ItemType::CREATURE.bits() as i32);
        mob.properties.ints.insert(PropertyInt::Level, 12);
        mob.properties
            .strings
            .insert(PropertyString::Name, "Drudge Skulker".into());
        world.entities.insert(mob);
    }
    prepare(&mut client);

    let handle = client.create_handle();
    let event_tx = client.view_event_sender();
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let task = tokio::spawn(client.run_synthetic(shutdown_rx));

    SyntheticFixture {
        handle,
        event_tx,
        shutdown_tx: Some(shutdown_tx),
        task,
    }
}

fn engine_default(handle: &holtburger_core::ClientRuntimeHandle) -> LiveApiEngine {
    LiveApiEngine::start(
        handle.clone(),
        LiveApiEngineConfig {
            client_kind: "h3d",
            catalogs: None,
            ui: None,
            hud: None,
        },
    )
}

fn engine_with_hud(
    handle: &holtburger_core::ClientRuntimeHandle,
    hud: Arc<TestHudHook>,
) -> LiveApiEngine {
    LiveApiEngine::start(
        handle.clone(),
        LiveApiEngineConfig {
            client_kind: "h3d",
            catalogs: None,
            ui: None,
            hud: Some(hud),
        },
    )
}

fn world_pos(landblock: u32, x: f32, y: f32, z: f32) -> WorldPosition {
    WorldPosition {
        landblock_id: Guid(landblock),
        coords: Vector3::new(x, y, z),
        rotation: holtburger_common::Quaternion::identity(),
    }
}

fn set_entity_iid_prop(
    world: &mut holtburger_world::WorldState,
    sequence: u8,
    guid: Guid,
    property: PropertyInstanceId,
    value: Guid,
) {
    let _ = world.handle_message(
        &holtburger_protocol::messages::GameMessage::PublicUpdatePropertyInstanceId(Box::new(
            holtburger_protocol::messages::PublicUpdatePropertyInstanceIdData {
                sequence,
                property: property as u32,
                guid,
                value,
            },
        )),
    );
}

fn set_entity_int_prop_msg(
    world: &mut holtburger_world::WorldState,
    sequence: u8,
    guid: Guid,
    property: PropertyInt,
    value: i32,
) {
    let _ = world.handle_message(
        &holtburger_protocol::messages::GameMessage::PublicUpdatePropertyInt(Box::new(
            holtburger_protocol::messages::PublicUpdatePropertyIntData {
                sequence,
                property: property as u32,
                guid,
                value,
            },
        )),
    );
}

#[tokio::test]
async fn vendor_fill_preview_returns_a_trade_draft_and_honors_catalog_and_budget() {
    use holtburger_common::properties::WorldObjectPropertyAccessorsMut as _;
    use holtburger_content::spells::{ComponentDefinition, SpellComponentCategory};
    use holtburger_live_api::StaticReferenceCatalogs;
    use holtburger_protocol::messages::{
        GameEvent, GameEventMessage, GameMessage, ViewContentsEventData,
    };
    use holtburger_world::vendor::{CoreVendorItem, VendorState};
    use serde_json::json;

    const VENDOR: Guid = Guid(100);
    const OFFER: Guid = Guid(101);
    const SCARAB: u32 = 689;
    let fixture = spawn_synthetic_client_with(|client| {
        let player = client.world_mut().player.guid;
        client.seed_synthetic_player(player, "TestBot", WorldPosition::default());
        let world = client.world_mut();
        world
            .player_entity_mut()
            .unwrap()
            .set_int_prop(PropertyInt::CoinValue, 3000);
        world.handle_message(&GameMessage::GameEvent(Box::new(GameEventMessage {
            target: player,
            sequence: 0,
            event: GameEvent::ViewContents(Box::new(ViewContentsEventData {
                container: player,
                items: vec![],
            })),
        })));
        world.player.set_desired_component_level(SCARAB, 5);
        let mut offer = CoreVendorItem {
            guid: OFFER,
            wcid: SCARAB,
            ..Default::default()
        };
        offer.set_int_prop(
            PropertyInt::ItemType,
            ItemType::SPELL_COMPONENTS.bits() as i32,
        );
        offer.set_int_prop(PropertyInt::StackSize, 1);
        offer.set_int_prop(PropertyInt::MaxStackSize, 100);
        offer.set_int_prop(PropertyInt::Value, 10);
        world.vendor = Some(VendorState {
            vendor_guid: VENDOR,
            items: vec![offer],
            buy_multiplier: 1.0,
            sell_multiplier: 1.0,
            merchandise_item_types: ItemType::SPELL_COMPONENTS.bits(),
            value_limits: Default::default(),
            alternate_currency_wcid: 0,
            alternate_currency_amount: 0,
            alternate_currency_name: String::new(),
        });
    });
    let make_server = |catalogs| {
        start_server(
            fixture.handle.clone(),
            LiveApiServerConfig {
                client_kind: "h3d",
                port: 0,
                catalogs,
                ui: None,
                hud: None,
                discovery_dir: None,
                write_discovery: false,
            },
        )
    };
    let http = reqwest::Client::new();
    let preview = async |server: &LiveApiServerHandle, fill: Option<Value>| {
        let mut request = json!({ "kind": "vendor", "vendor": VENDOR });
        if let Some(fill) = fill {
            request["fill"] = fill;
        }
        let response = http
            .post(format!("{}/v1/preview", server.base_url()))
            .json(&request)
            .send()
            .await
            .unwrap();
        (response.status(), response.json::<Value>().await.unwrap())
    };
    let without_catalog = make_server(None).await.unwrap();
    let (_, unsupported) = preview(&without_catalog, Some(json!({}))).await;
    assert_eq!(unsupported["code"], "unsupported_capability");
    let (status, plain) = preview(&without_catalog, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(plain["sequence"], 0);
    assert_eq!(plain["outcome"]["kind"], "ready");
    assert!(plain["outcome"].get("fill").is_none());
    assert!(plain["outcome"].get("draft").is_none());

    let server = make_server(Some(StaticReferenceCatalogs {
        spells: Arc::default(),
        skills: Arc::default(),
        terrain: None,
        spell_components: Arc::new(
            [(
                1,
                ComponentDefinition {
                    wcid: Some(SCARAB),
                    name: "Iron Scarab".into(),
                    icon: 0,
                    category: Some(SpellComponentCategory::Scarab),
                },
            )]
            .into(),
        ),
    }))
    .await
    .unwrap();
    let info: Value = http
        .get(format!("{}/v1/info", server.base_url()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        info["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("content.spell-components"))
    );
    let (status, filled) =
        preview(&server, Some(json!({ "category": "scarab", "budget": 50 }))).await;
    assert_eq!(status, StatusCode::OK);
    let outcome = &filled["outcome"];
    assert_eq!(
        outcome["fill"],
        json!({
            "draft": { "vendor": VENDOR, "buys": [{ "item": OFFER, "amount": 5 }], "sells": [] },
            "shortfalls": [], "budgetReached": false,
        })
    );
    assert_eq!(outcome["quote"]["buys"][0]["total"], 50);
    let mut submission = outcome["fill"]["draft"].clone();
    submission["kind"] = json!("vendor-trade");
    assert!(matches!(
        serde_json::from_value::<ApiCommand>(submission).unwrap(),
        ApiCommand::VendorTrade(_)
    ));

    let (status, limited) = preview(&server, Some(json!({ "budget": 49 }))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(limited["outcome"]["fill"]["budgetReached"], true);
    assert_eq!(limited["outcome"]["fill"]["draft"]["buys"], json!([]));
    assert_eq!(
        limited["outcome"]["quote"]["currencies"][0]["current"],
        3000
    );
    let read_targets = async |server: &LiveApiServerHandle| {
        http.get(format!("{}/v1/self/component-targets", server.base_url()))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    let write_targets = async |server: &LiveApiServerHandle, character: Value, changes: Value| {
        let response = http.post(format!("{}/v1/command", server.base_url()))
            .json(&json!({ "command": { "kind": "set-component-targets", "character": character, "changes": changes } }))
            .send().await.unwrap();
        (response.status(), response.json::<Value>().await.unwrap())
    };
    let saved = read_targets(&without_catalog).await;
    let character = saved["character"].clone();
    assert_eq!(saved["targets"], json!([[SCARAB, 5]]));
    assert_eq!(
        saved["maxTarget"],
        holtburger_core::client::inventory::component_targets::MAX_COMPONENT_TARGET
    );
    let edit = json!({ "kind": "edit", "quantities": [[SCARAB, 9]] });
    let (_, denied) = write_targets(&without_catalog, character.clone(), edit.clone()).await;
    assert_eq!(denied["code"], "unsupported_capability");
    let (status, wrong_character) = write_targets(&server, json!(OFFER), edit.clone()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(wrong_character["code"], "invalid_request");
    assert!(
        wrong_character["message"]
            .as_str()
            .unwrap()
            .contains("no longer active")
    );
    assert_eq!(read_targets(&server).await["targets"], json!([[SCARAB, 5]]));
    let (status, edited) = write_targets(&server, character.clone(), edit).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(edited["accepted"], true);
    assert_eq!(
        read_targets(&without_catalog).await["targets"],
        json!([[SCARAB, 9]])
    );
    let (status, refilled) = preview(&server, Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        refilled["outcome"]["fill"]["draft"]["buys"],
        json!([{ "item": OFFER, "amount": 9 }])
    );
    let (status, cleared) =
        write_targets(&without_catalog, character, json!({ "kind": "clear" })).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cleared["accepted"], true);
    assert_eq!(read_targets(&server).await["targets"], json!([]));
}

#[tokio::test]
async fn spell_browsing_resolves_effective_ingredients_for_target_edits() {
    use holtburger_common::properties::WorldObjectPropertyAccessorsMut as _;
    use holtburger_content::spells::{ComponentDefinition, SpellComponentCategory};
    use holtburger_core::ClientCommand;
    use holtburger_dat::file_type::spell_table::SpellBase;
    use holtburger_live_api::StaticReferenceCatalogs;
    use holtburger_world::spell::{MagicSchool, SpellCatalog};
    use holtburger_world::stats::{Skill, SkillType, TrainingLevel};
    use serde_json::json;

    const WAR_SPELL: u32 = 11;
    const LIFE_SPELL: u32 = 12;
    const UNKNOWN_SPELL: u32 = 13;
    const SCARAB_COMPONENT: u32 = 3;
    const PRISMATIC_COMPONENT: u32 = 188;
    const SCARAB_WCID: u32 = 690;
    const TAPER_WCID: u32 = 20634;
    let mut spells = SpellCatalog::default();
    for (id, name, school) in [
        (WAR_SPELL, "Armor Breaker", MagicSchool::WarMagic),
        (LIFE_SPELL, "Armor Erosion", MagicSchool::LifeMagic),
        (UNKNOWN_SPELL, "Armor Piercer", MagicSchool::WarMagic),
    ] {
        spells.spells.insert(
            id,
            SpellBase {
                name: name.into(),
                school: school as u32,
                components: [SCARAB_COMPONENT, 7, 0, 0, 0, 0, 0, 0],
                ..SpellBase::default()
            }
            .into(),
        );
    }
    let spells = Arc::new(spells);
    let fixture = spawn_synthetic_client_with(|client| {
        let player = client.world_mut().player.guid;
        client.seed_synthetic_player(player, "TestBot", WorldPosition::default());
        let world = client.world_mut();
        world.spell_catalog = Arc::clone(&spells);
        world
            .player
            .spells
            .extend([(WAR_SPELL, 1.0), (LIFE_SPELL, 1.0)]);
        world
            .player_entity_mut()
            .unwrap()
            .set_int_prop(PropertyInt::AugmentationInfusedWarMagic, 1);
        world.player.skills.insert(
            SkillType::WarMagic,
            Skill {
                skill_type: SkillType::WarMagic,
                ranks: 0,
                max_ranks: 0,
                init: 100,
                spent_xp: 0,
                next_rank_xp: None,
                base: 100,
                current: 100,
                training: TrainingLevel::Trained,
                trained_cost: 0,
                specialized_cost: 0,
                breakdown: Default::default(),
            },
        );
    });
    fixture
        .handle
        .send_user_acknowledged(ClientCommand::RequestCurrentApplicationState)
        .await
        .unwrap();
    let server = start_server(
        fixture.handle.clone(),
        LiveApiServerConfig {
            client_kind: "holtburger-cli",
            port: 0,
            catalogs: Some(StaticReferenceCatalogs {
                spells: Arc::clone(&spells),
                skills: Arc::default(),
                terrain: None,
                spell_components: Arc::new(
                    [
                        (
                            SCARAB_COMPONENT,
                            ComponentDefinition {
                                wcid: Some(SCARAB_WCID),
                                name: "Copper Scarab".into(),
                                icon: 0,
                                category: Some(SpellComponentCategory::Scarab),
                            },
                        ),
                        (
                            PRISMATIC_COMPONENT,
                            ComponentDefinition {
                                wcid: Some(TAPER_WCID),
                                name: "Prismatic Taper".into(),
                                icon: 0,
                                category: Some(SpellComponentCategory::Taper),
                            },
                        ),
                    ]
                    .into(),
                ),
            }),
            ui: None,
            hud: None,
            discovery_dir: None,
            write_discovery: false,
        },
    )
    .await
    .unwrap();
    let http = reqwest::Client::new();
    let get = async |path: &str| {
        http.get(format!("{}{path}", server.base_url()))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };

    let known = get("/v1/content/spells?known=true&search=armor&include=effectiveComponents").await;
    assert_eq!(known.as_array().unwrap().len(), 2);
    assert_eq!(known[0]["id"], WAR_SPELL);
    assert_eq!(known[0]["components"], json!([SCARAB_COMPONENT, 7]));
    let effective = &known[0]["effectiveComponents"];
    assert_eq!(effective["kind"], "ready");
    assert_eq!(
        effective["ingredients"],
        json!([
            { "componentId": SCARAB_COMPONENT, "name": "Copper Scarab", "wcid": SCARAB_WCID, "unitsPerCast": 1 },
            { "componentId": PRISMATIC_COMPONENT, "name": "Prismatic Taper", "wcid": TAPER_WCID, "unitsPerCast": 3 },
        ])
    );
    assert_eq!(known[1]["effectiveComponents"]["kind"], "pending");
    let batch = get(&format!("/v1/content/spells?ids={LIFE_SPELL},{WAR_SPELL},{WAR_SPELL}&school=war&include=effectiveComponents")).await;
    assert_eq!(batch, json!([known[0]]));
    let detail = get(&format!("/v1/content/spells/{WAR_SPELL}")).await;
    assert!(detail.get("effectiveComponents").is_none());
    let detail = get(&format!(
        "/v1/content/spells/{WAR_SPELL}?include=effectiveComponents"
    ))
    .await;
    assert_eq!(detail, known[0]);
    let inspection: Value = http
        .post(format!("{}/v1/preview", server.base_url()))
        .json(&json!({ "kind": "spell-inspection", "spellId": WAR_SPELL }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(inspection["kind"], "spell-inspection");
    assert_eq!(inspection["outcome"]["kind"], "ready");
    assert_eq!(
        inspection["outcome"]["formula"]["ingredients"],
        effective["ingredients"]
    );
    // Carried inventory has not been announced yet, so component readiness stays null (pending).
    assert!(inspection["outcome"]["readiness"]["hasComponents"].is_null());
    assert!(
        inspection["outcome"]["readiness"]
            .get("missingComponents")
            .is_none()
    );
    let components = get("/v1/content/spell-components?search=taper").await;
    assert_eq!(
        components,
        json!([
            { "componentId": PRISMATIC_COMPONENT, "wcid": TAPER_WCID, "name": "Prismatic Taper", "category": "taper" },
        ])
    );
    let query = serde_json::from_value(json!({
        "kind": "content-spells", "ids": [LIFE_SPELL], "include": "effectiveComponents"
    }))
    .unwrap();
    assert_eq!(
        server.engine().query(query).await.unwrap(),
        json!([known[1]])
    );

    assert!(get("/v1/vendor").await.is_null());
    let targets = get("/v1/self/component-targets").await;
    assert_eq!(effective["character"], targets["character"]);
    let wcid = &effective["ingredients"][1]["wcid"];
    let edited: CommandResponse = http.post(format!("{}/v1/command", server.base_url()))
        .json(&json!({ "command": { "kind": "set-component-targets", "character": effective["character"],
            "changes": { "kind": "edit", "quantities": [[wcid, 60]] }
        } }))
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert!(edited.accepted);
    assert_eq!(
        get("/v1/self/component-targets").await["targets"],
        json!([[TAPER_WCID, 60]])
    );
}

#[tokio::test]
async fn engine_reads_previews_wait_settled_pause_and_ring_wraparound() {
    let fixture = spawn_synthetic_client();
    let ui = Arc::new(TestUiHook::default());
    let engine = LiveApiEngine::start(
        fixture.handle.clone(),
        LiveApiEngineConfig {
            client_kind: "h3d",
            catalogs: None,
            ui: Some(ui.clone()),
            hud: None,
        },
    );

    // Capabilities auto-derive from mounted hooks (ui mounted, hud not mounted).
    let info = engine.info().await.unwrap();
    assert_eq!(info.client, "h3d");
    assert_eq!(info.world_name.as_deref(), Some("Coldeve"));
    assert!(info.capabilities.contains(&"core.movement".to_string()));
    assert!(info.capabilities.contains(&"ui.selection".to_string()));
    assert!(!info.capabilities.contains(&"h3d.hud".to_string()));

    // Unicast read of entities & raw properties.
    let detail = engine.entity_detail(Guid(0x8000_0042), true).await.unwrap();
    assert_eq!(detail.summary.name, "Drudge Skulker");
    assert_eq!(detail.summary.wcid, Some(192));
    let facts = detail
        .summary
        .facts
        .expect("entity detail should include typed facts");
    assert!(
        !facts.blocks_movement,
        "entities with null landblockId must not report blocksMovement"
    );
    let props = detail
        .properties
        .expect("properties=true should include raw props");
    assert_eq!(props.ints.get("Level"), Some(&12));

    // Synchronous preview via handle.read.
    let preview = engine
        .preview(ApiPreviewRequest::ItemUseTarget {
            source: Guid(0x5000_0001),
            target: Guid(0x8000_0042),
        })
        .await
        .unwrap();
    assert!(matches!(preview, ApiPreviewResponse::ItemUseTarget(_)));

    // Outdoor coordinate conversion preview round-trips cleanly.
    let outdoor = engine
        .preview(ApiPreviewRequest::OutdoorCoords {
            coords: Some("42.3N, 15.8E".into()),
            position: None,
        })
        .await
        .unwrap();
    let ApiPreviewResponse::OutdoorCoords(converted) = outdoor else {
        panic!("expected OutdoorCoords preview response, got {outdoor:?}");
    };
    assert_eq!(converted.outdoor_coords.label, "42.3N, 15.8E");
    assert!(!converted.position.is_indoors());

    let roundtrip = engine
        .preview(ApiPreviewRequest::OutdoorCoords {
            coords: None,
            position: Some(converted.position),
        })
        .await
        .unwrap();
    let ApiPreviewResponse::OutdoorCoords(back) = roundtrip else {
        panic!("expected OutdoorCoords preview response, got {roundtrip:?}");
    };
    assert_eq!(back.outdoor_coords.label, "42.3N, 15.8E");

    // Multi-decimal outdoor coords parse as exact unbiased degrees without adding +0.05 bias.
    let precise = engine
        .preview(ApiPreviewRequest::OutdoorCoords {
            coords: Some("61.8919S, 82.1655E".into()),
            position: None,
        })
        .await
        .unwrap();
    let ApiPreviewResponse::OutdoorCoords(precise) = precise else {
        panic!("expected OutdoorCoords preview response, got {precise:?}");
    };
    assert!((precise.outdoor_coords.lat - -61.8919).abs() < 1e-4);
    assert!((precise.outdoor_coords.lon - 82.1655).abs() < 1e-4);
    assert_eq!(precise.outdoor_coords.label, "61.8S, 82.1E");
    assert_eq!(precise.position.landblock_id, Guid(0xE632_000A));

    // Selection hook round-trip emits selection-changed; unmounted hud hook returns UnsupportedCapability.
    let seq_before_sel = engine.event_log().latest_seq();
    engine
        .execute(
            ApiCommand::SetSelection {
                guid: Some(Guid(0x8000_0042)),
            },
            WaitPolicy::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        engine.selection().await.unwrap().guid,
        Some(Guid(0x8000_0042))
    );
    let sel_page = engine.event_log().read_since(seq_before_sel, None, 10);
    assert!(sel_page.events.iter().any(|env| matches!(
        env.event,
        ApiEvent::SelectionChanged {
            guid: Some(Guid(0x8000_0042))
        }
    )));
    let hud_err = engine
        .execute(
            ApiCommand::HudClearMarkers { namespace: None },
            WaitPolicy::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(hud_err.code, ApiErrorCode::UnsupportedCapability);

    // wait: settled catches terminal LocalNavigationFinished for a zero-distance MoveTo.
    let steer_res = engine
        .execute(
            ApiCommand::Steer(LocalSteeringRequest {
                goal: LocalSteeringGoal::MoveTo {
                    destination: WorldPosition::default(),
                    arrival_distance: 1.0,
                    gait: Default::default(),
                    final_heading: None,
                },
                stuck_timeout_ms: 2_000,
                max_duration_ms: Some(5_000),
            }),
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(3_000),
            },
        )
        .await
        .unwrap();
    assert!(steer_res.accepted);
    assert!(steer_res.settled);

    // Pausing automation immediately rejects automation commands.
    fixture.handle.set_automation_paused(true).unwrap();
    let paused_err = engine
        .execute(
            ApiCommand::QueryHealth {
                guid: Guid(0x8000_0042),
            },
            WaitPolicy::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(paused_err.code, ApiErrorCode::AutomationPaused);

    // Ring buffer wraparound reports droppedBefore cleanly.
    let log = EventLog::new();
    for i in 0..(EVENT_LOG_CAPACITY + 5) {
        log.push(
            ApiEventTopic::Chat,
            ApiEvent::Chat {
                channel: "say".into(),
                speaker: None,
                message: format!("msg {i}"),
                chat_type_id: None,
            },
        );
    }
    let page = log.read_since(1, None, 10);
    assert_eq!(page.dropped_before, Some(6));
    assert_eq!(page.events.first().unwrap().seq, 6);
    // Caller who already consumed seq 1..=5 missed nothing when oldest retained is 6.
    let exact = log.read_since(5, None, 10);
    assert_eq!(exact.dropped_before, None);
    assert_eq!(exact.events.first().unwrap().seq, 6);
    // Caller at seq 4 genuinely missed seq 5.
    assert_eq!(log.read_since(4, None, 10).dropped_before, Some(6));
}

#[tokio::test]
async fn localhost_server_guards_openapi_long_poll_ws_and_discovery() {
    let fixture = spawn_synthetic_client();
    let ui = Arc::new(TestUiHook::default());
    let hud = Arc::new(TestHudHook::default());
    let discovery_dir = tempdir().unwrap();

    let server: LiveApiServerHandle = start_server(
        fixture.handle.clone(),
        LiveApiServerConfig {
            client_kind: "h3d",
            port: 0,
            catalogs: None,
            ui: Some(ui),
            hud: Some(hud),
            discovery_dir: Some(discovery_dir.path().to_path_buf()),
            write_discovery: true,
        },
    )
    .await
    .unwrap();

    let discovery_path = server.discovery_path().unwrap().to_path_buf();
    assert!(discovery_path.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&discovery_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "discovery file must be owner-only 0600");
    }

    let http = reqwest::Client::new();
    let base = server.base_url();

    // 1. Browser Origin header and non-loopback Host header (DNS rebinding) -> 403.
    let origin_resp = http
        .get(format!("{base}/v1/info"))
        .header("Origin", "https://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(origin_resp.status(), StatusCode::FORBIDDEN);
    let origin_body: Value = origin_resp.json().await.unwrap();
    assert_eq!(origin_body["code"], "forbidden_origin");

    let host_resp = http
        .get(format!("{base}/v1/info"))
        .header("Host", "evil.example:17440")
        .send()
        .await
        .unwrap();
    assert_eq!(host_resp.status(), StatusCode::FORBIDDEN);
    let host_body: Value = host_resp.json().await.unwrap();
    assert_eq!(host_body["code"], "forbidden_host");

    // 2. GET / returns the Markdown agent guide with live capabilities and OpenAPI breadcrumb.
    let guide_resp = http
        .get(format!("{base}/"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let guide_ct = guide_resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        guide_ct.starts_with("text/markdown"),
        "expected text/markdown content-type, got {guide_ct}"
    );
    let guide_body = guide_resp.text().await.unwrap();
    assert!(guide_body.contains("**Client**: `h3d`"));
    assert!(guide_body.contains("`h3d.hud`"));
    assert!(guide_body.contains("/v1/openapi.json"));
    assert!(guide_body.contains("[Label](0xHEX)"));

    // 3. GET /v1/openapi.json returns valid OpenAPI 3.1 covering routes & schemas.
    let spec: Value = http
        .get(format!("{base}/v1/openapi.json"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        spec["openapi"]
            .as_str()
            .is_some_and(|v| v.starts_with("3.1"))
    );
    let paths = spec["paths"].as_object().expect("openapi paths object");
    for required in [
        "/v1/info",
        "/v1/events",
        "/v1/self",
        "/v1/self/component-targets",
        "/v1/entities",
        "/v1/entities/{guid}",
        "/v1/world/cells",
        "/v1/screenshot",
        "/v1/content/spells",
        "/v1/content/spells/{id}",
        "/v1/content/spell-components",
        "/v1/preview",
        "/v1/command",
        "/v1/ws",
    ] {
        assert!(
            paths.contains_key(required),
            "missing OpenAPI path {required}"
        );
    }
    let schemas = spec["components"]["schemas"]
        .as_object()
        .expect("openapi components.schemas");
    for required_schema in [
        "ApiCommand",
        "ApiEvent",
        "ApiQuery",
        "ApiPreviewRequest",
        "ApiPreviewResponse",
        "CommandOutcome",
        "CombatFeedbackDetail",
        "EntityFactsView",
        "WeaponProfileView",
        "InventoryItemView",
        "InventoryItemDeltaView",
        "RemovedInventoryItemView",
        "ProjectileSupply",
        "ItemUseCompletionView",
        "ItemUseOutcome",
        "AutoMergeOutcome",
        "ObjectInspectionView",
        "SalvagePreviewBagView",
        "SalvageSubmitOutcomeView",
        "VendorPreviewView",
        "VendorFillOptions",
        "VendorFillView",
        "VendorTradeResultView",
        "FellowshipView",
        "AllegianceView",
        "SpellInspectionPreview",
        "SpellCastReadinessView",
        "SpellCastingRoute",
        "SpellInclude",
        "SpellDefinitionView",
        "CharacterSpellFormulaView",
        "SpellIngredientView",
        "SpellComponentView",
        "ComponentTargetChanges",
        "WsClientFrame",
        "WsServerFrame",
        "ConfirmationType",
        "OutdoorCoordsView",
    ] {
        assert!(
            schemas.contains_key(required_schema),
            "missing OpenAPI schema {required_schema}"
        );
    }

    let spell_list = &paths["/v1/content/spells"]["get"];
    let parameters = spell_list["parameters"].as_array().unwrap();
    for name in ["known", "search", "school", "ids", "include"] {
        assert!(parameters.iter().any(|parameter| parameter["name"] == name));
    }
    assert_eq!(
        schemas["SpellInclude"]["enum"],
        serde_json::json!(["effectiveComponents"])
    );
    for (path, response) in [
        ("/v1/content/spells", "SpellDefinitionView"),
        ("/v1/content/spell-components", "SpellComponentView"),
    ] {
        assert_eq!(
            paths[path]["get"]["responses"]["200"]["content"]["application/json"]["schema"]["items"]
                ["$ref"],
            format!("#/components/schemas/{response}"),
        );
    }
    assert!(
        schemas["ApiCommand"]
            .to_string()
            .contains("set-component-targets")
    );
    assert!(
        schemas["ApiPreviewRequest"]
            .to_string()
            .contains("spell-inspection")
    );
    assert!(
        schemas["ApiPreviewRequest"]
            .to_string()
            .contains("\"fill\"")
    );

    // Anti-drift check: every concrete `/v1/...` path and `components.schemas.<Name>` mentioned in
    // GET / exists in OpenAPI.
    for raw in guide_body.split(|c: char| {
        !matches!(
            c,
            'a'..='z' | 'A'..='Z' | '0'..='9' | '/' | '-' | '_' | '.' | '{' | '}'
        )
    }) {
        let token = raw.trim_end_matches('.');
        if let Some(rest) = token.strip_prefix("/v1/")
            && !rest.is_empty()
            && token != "/v1/openapi.json"
        {
            assert!(
                paths.contains_key(token),
                "GET / agent guide references '{token}' which is not in OpenAPI paths"
            );
        }
        if let Some(schema_name) = token.strip_prefix("components.schemas.")
            && !schema_name.is_empty()
        {
            assert!(
                schemas.contains_key(schema_name),
                "GET / agent guide references schema '{schema_name}' which is not in OpenAPI components.schemas"
            );
        }
    }
    assert!(
        paths["/v1/info"]["get"]["summary"].as_str().is_some(),
        "OpenAPI routes should declare summaries"
    );
    let entity_params = paths["/v1/entities/{guid}"]["get"]["parameters"]
        .as_array()
        .expect("entity detail path should declare parameters");
    assert!(
        entity_params
            .iter()
            .any(|p| p["name"] == "guid" && p["in"] == "path"),
        "OpenAPI /v1/entities/{{guid}} should declare guid path parameter"
    );

    // 2b. Malformed JSON command returns structured JSON ApiError instead of plain text.
    let bad_cmd_resp = http
        .post(format!("{base}/v1/command"))
        .header("Content-Type", "application/json")
        .body(r#"{"command":{"kind":"nonexistent-command"}}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(bad_cmd_resp.status(), StatusCode::BAD_REQUEST);
    let bad_cmd_body: Value = bad_cmd_resp.json().await.unwrap();
    assert_eq!(bad_cmd_body["code"], "invalid_request");

    // 2c. GET /v1/screenshot returns JSON with base64 image data and frame-atomic camera projection.
    let shot_resp = http
        .get(format!("{base}/v1/screenshot?maxWidth=640&quality=0.75"))
        .send()
        .await
        .unwrap();
    assert_eq!(shot_resp.status(), StatusCode::OK);
    let shot: Value = shot_resp.json().await.unwrap();
    assert_eq!(shot["contentType"], "image/jpeg");
    assert_eq!(shot["dataBase64"], "/9j/2Q==");
    assert_eq!(shot["camera"]["width"], 640);
    assert_eq!(shot["camera"]["height"], 360);
    assert_eq!(shot["camera"]["position"]["landblockId"], 0x8802_02acu32);
    assert_eq!(shot["camera"]["fovYDeg"], 60.0);
    assert_eq!(shot["camera"]["forward"]["y"], 1.0);
    assert_eq!(shot["camera"]["right"]["x"], 1.0);
    assert_eq!(shot["camera"]["up"]["z"], 1.0);

    // 2d. POST /v1/preview raycast accepts rotation-free camera.position directly as `from`/`to`.
    let ray_from = shot["camera"]["position"].clone();
    let ray_to = serde_json::json!({
        "landblockId": shot["camera"]["position"]["landblockId"],
        "coords": { "x": 224.0, "y": -10.0, "z": 2.25 }
    });
    let ray_resp = http
        .post(format!("{base}/v1/preview"))
        .json(&serde_json::json!({
            "kind": "raycast",
            "rays": [{ "from": ray_from, "to": ray_to }]
        }))
        .send()
        .await
        .unwrap();
    // Synthetic fixture has no spatial collision scene (501 unsupported_capability), proving
    // rotation-free camera.position passed deserialization rather than failing with 400.
    assert_eq!(ray_resp.status(), StatusCode::NOT_IMPLEMENTED);
    let ray_body: Value = ray_resp.json().await.unwrap();
    assert_eq!(ray_body["code"], "unsupported_capability");

    // 3. Long-poll GET /v1/events wakes on matching chat event & ignores motion floods.
    for i in 0..(EVENT_LOG_CAPACITY + 50) {
        let _ = fixture.event_tx.send(ClientViewEvent::EntityMoved {
            guid: Guid(0x8000_0042),
            pos: WorldPosition {
                landblock_id: Guid(0),
                coords: Vector3 {
                    x: i as f32 * 0.01,
                    y: 0.0,
                    z: 0.0,
                },
                rotation: Default::default(),
            },
        });
    }
    let poll_http = http.clone();
    let poll_url = format!("{base}/v1/events?since=0&topics=chat&waitMs=2000");
    let poll_task = tokio::spawn(async move {
        poll_http
            .get(poll_url)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<EventsPage>()
            .await
            .unwrap()
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    let _ = fixture.event_tx.send(ClientViewEvent::Chat {
        speaker: ChatSpeaker::from_guid("Ally".into(), Guid(0x5000_0002)),
        message: "portal up!".into(),
        chat_type: holtburger_protocol::messages::ChatMessageTypeId::from_raw(2),
    });
    let page = tokio::time::timeout(Duration::from_secs(2), poll_task)
        .await
        .expect("long-poll must wake promptly")
        .unwrap();
    assert!(page.dropped_before.is_none());
    assert_eq!(page.events.len(), 1);
    assert_eq!(page.events[0].topic, ApiEventTopic::Chat);

    // 4. WebSocket handles query, command, and filtered subscribe identically to REST.
    let mut ws_req = server.ws_url().into_client_request().unwrap();
    ws_req.headers_mut().remove("Origin");
    let (mut ws, _) = tokio_tungstenite::connect_async(ws_req).await.unwrap();

    let query_frame = serde_json::to_string(&WsClientFrame::Query {
        id: 1,
        query: ApiQuery::SelfState,
    })
    .unwrap();
    ws.send(WsMessage::Text(query_frame.into())).await.unwrap();
    let resp_msg = ws.next().await.unwrap().unwrap();
    let resp: WsServerFrame = serde_json::from_str(resp_msg.to_text().unwrap()).unwrap();
    match resp {
        WsServerFrame::Response { id, result } => {
            assert_eq!(id, 1);
            assert_eq!(result["name"], "TestBot");
        }
        other => panic!("expected response frame, got {other:?}"),
    }

    // Invalid WS frame preserves caller correlation `id` in the error reply.
    ws.send(WsMessage::Text(
        r#"{"kind":"query","id":77,"query":{"kind":"nonexistent-query"}}"#.into(),
    ))
    .await
    .unwrap();
    let err_msg = ws.next().await.unwrap().unwrap();
    let err_frame: WsServerFrame = serde_json::from_str(err_msg.to_text().unwrap()).unwrap();
    match err_frame {
        WsServerFrame::Error { id, error } => {
            assert_eq!(id, 77);
            assert_eq!(error.code, ApiErrorCode::InvalidRequest);
        }
        other => panic!("expected error frame with preserved id, got {other:?}"),
    }

    let sub_frame = serde_json::to_string(&WsClientFrame::Subscribe {
        id: 2,
        topics: vec![ApiEventTopic::Movement],
        since: None,
        include_motion_hz: None,
    })
    .unwrap();
    ws.send(WsMessage::Text(sub_frame.into())).await.unwrap();
    let _sub_ack = ws.next().await.unwrap().unwrap();

    let _ = fixture
        .event_tx
        .send(ClientViewEvent::LocalNavigationFinished(
            holtburger_core::client::steering::LocalNavigationFinished {
                correlation_id: 99,
                outcome: LocalNavigationOutcome::Arrived,
                stuck_detail: None,
                navigation_detail: None,
            },
        ));
    let pushed = tokio::time::timeout(Duration::from_secs(2), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let pushed_frame: WsServerFrame = serde_json::from_str(pushed.to_text().unwrap()).unwrap();
    assert!(matches!(
        pushed_frame,
        WsServerFrame::Event { envelope } if envelope.topic == ApiEventTopic::Movement
    ));

    // 5. POST /v1/command logout transitions lifecycle, updates discovery file, and Drop removes it.
    let logout_resp: CommandResponse = http
        .post(format!("{base}/v1/command"))
        .json(&CommandRequest {
            command: ApiCommand::Logout,
            wait: WaitPolicy::default(),
        })
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(logout_resp.accepted);
    let mut updated = Value::Null;
    for _ in 0..40 {
        if let Ok(raw) = std::fs::read_to_string(&discovery_path)
            && let Ok(json) = serde_json::from_str::<Value>(&raw)
        {
            updated = json;
            if updated["lifecycle"] == "logging-out" {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(updated["lifecycle"], "logging-out");

    drop(server);
    assert!(
        !discovery_path.exists(),
        "discovery file must be removed when LiveApiServerHandle drops"
    );
}

#[tokio::test]
async fn dx_fixes_use_rejection_contained_distance_and_flat_appraisal() {
    use holtburger_common::properties::{PropertyInstanceId, Usable};
    use holtburger_live_api::types::{AppraisalStatus, EntityFilter};
    use holtburger_world::inspection::{ObjectInspectionOutcome, ObjectInspectionResult};

    let mut client = ClientRuntime::synthetic_in_world("test_account", Some("Coldeve".into()));
    let player_guid = Guid(0x5000_0001);
    let mob_guid = Guid(0x8000_0042);
    let door_guid = Guid(0x7000_0099);
    let pack_item_guid = Guid(0x9000_0001);

    {
        let world = client.world_mut();
        world.player.guid = player_guid;
        let mut player = Entity::new(
            player_guid,
            "TestBot".into(),
            WorldPosition {
                landblock_id: Guid(0x0101_0001),
                coords: Vector3::new(10.0, 10.0, 0.0),
                rotation: Default::default(),
            },
        );
        player.flags = ObjectDescriptionFlag::PLAYER;
        player
            .properties
            .ints
            .insert(PropertyInt::ItemType, ItemType::CREATURE.bits() as i32);
        world.entities.insert(player);

        let mut mob = Entity::new(
            mob_guid,
            "Drudge".into(),
            WorldPosition {
                landblock_id: Guid(0x0101_0001),
                coords: Vector3::new(14.0, 10.0, 0.0),
                rotation: Default::default(),
            },
        );
        mob.flags = ObjectDescriptionFlag::ATTACKABLE;
        mob.properties
            .ints
            .insert(PropertyInt::ItemType, ItemType::CREATURE.bits() as i32);
        world.entities.insert(mob);

        let mut door = Entity::new(
            door_guid,
            "Lever Door".into(),
            WorldPosition {
                landblock_id: Guid(0x0101_0001),
                coords: Vector3::new(12.0, 10.0, 0.0),
                rotation: Default::default(),
            },
        );
        door.flags = ObjectDescriptionFlag::DOOR;
        door.properties
            .ints
            .insert(PropertyInt::ItemUseable, Usable::NO.bits() as i32);
        world.entities.insert(door);

        let pack_item = Entity::new(
            pack_item_guid,
            "Tumerok Key".into(),
            WorldPosition::default(),
        );
        world.entities.insert(pack_item);
        let _ = world.handle_message(
            &holtburger_protocol::messages::GameMessage::PublicUpdatePropertyInstanceId(Box::new(
                holtburger_protocol::messages::PublicUpdatePropertyInstanceIdData {
                    sequence: 1,
                    property: PropertyInstanceId::Container as u32,
                    guid: pack_item_guid,
                    value: player_guid,
                },
            )),
        );
    }

    let handle = client.create_handle();
    let event_tx = client.view_event_sender();
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let task = tokio::spawn(client.run_synthetic(shutdown_rx));

    let engine = LiveApiEngine::start(
        handle,
        LiveApiEngineConfig {
            client_kind: "h3d",
            catalogs: None,
            ui: None,
            hud: None,
        },
    );

    // 1. Direct use of a Usable::NO door fails fast with InvalidRequest instead of timing out.
    let err = engine
        .execute(
            ApiCommand::UseEntity {
                guid: door_guid,
                unrestricted: false,
            },
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(5_000),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, ApiErrorCode::InvalidRequest);
    assert!(
        err.message.contains("Lever Door"),
        "expected door rejection message, got: {}",
        err.message
    );

    // 2. Contained inventory item has distance_to_self == None while world mob has ~4.0m,
    //    and `EntityFilter.container` returns only items inside that container.
    let entities = engine
        .entities(holtburger_live_api::EntityFilter::default())
        .await
        .unwrap();
    let key_summary = entities
        .iter()
        .find(|e| e.guid == pack_item_guid)
        .expect("pack item in entities");
    assert_eq!(key_summary.container, Some(player_guid));
    assert_eq!(key_summary.distance_to_self, None);

    let contained = engine
        .entities(EntityFilter {
            container: Some(player_guid),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(contained.len(), 1);
    assert_eq!(contained[0].guid, pack_item_guid);
    let pack_detail = engine.entity_detail(pack_item_guid, false).await.unwrap();
    assert!(
        !pack_detail
            .summary
            .facts
            .expect("pack item facts")
            .blocks_movement,
        "contained inventory items must not report blocksMovement = true"
    );
    let door_detail = engine.entity_detail(door_guid, false).await.unwrap();
    assert!(
        door_detail
            .summary
            .facts
            .expect("door facts")
            .blocks_movement,
        "placed solid world doors should report blocksMovement = true"
    );

    let mob_summary = entities
        .iter()
        .find(|e| e.guid == mob_guid)
        .expect("mob in entities");
    assert!(
        mob_summary
            .distance_to_self
            .is_some_and(|d| (d - 4.0).abs() < 1e-3),
        "expected ~4.0m distance for world mob, got {:?}",
        mob_summary.distance_to_self
    );

    // 3. AppraisalCompleted flattens ObjectInspectionResult outcome cleanly.
    let seq_before = engine.event_log().latest_seq();
    let _ = event_tx.send(ClientViewEvent::ObjectInspectionResult(
        ObjectInspectionResult {
            guid: door_guid,
            outcome: ObjectInspectionOutcome::Unavailable {
                reason: "test failure".into(),
            },
        },
    ));
    let page = engine.event_log().poll(seq_before, None, 10, 500).await;
    let appraisal_evt = page
        .events
        .iter()
        .find_map(|env| match &env.event {
            ApiEvent::AppraisalCompleted {
                guid,
                facts_only,
                status,
                reason,
                inspection,
            } => Some((
                *guid,
                *facts_only,
                *status,
                reason.clone(),
                inspection.clone(),
            )),
            _ => None,
        })
        .expect("AppraisalCompleted event recorded");
    assert_eq!(appraisal_evt.0, door_guid);
    assert!(!appraisal_evt.1);
    assert_eq!(appraisal_evt.2, AppraisalStatus::Unavailable);
    assert_eq!(appraisal_evt.3.as_deref(), Some("test failure"));
    assert_eq!(appraisal_evt.4, None);

    // 4. Character options view exposes all 53 boolean options and rejects default sentinels.
    let opts = engine.character_options().await.unwrap();
    assert!(opts.options.contains_key("IgnoreFellowshipRequests"));
    assert!(!opts.options.contains_key("CharacterOptions1Default"));
    let sentinel_err = engine
        .execute(
            ApiCommand::SetCharacterOption {
                option: holtburger_common::CharacterOption::CharacterOptions1Default,
                value: true,
            },
            WaitPolicy::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(sentinel_err.code, ApiErrorCode::InvalidRequest);

    // 5. Out-of-range ReadBookPage rejects cleanly with InvalidRequest instead of disconnecting client.
    let book_err = engine
        .execute(
            ApiCommand::ReadBookPage {
                book: door_guid,
                page_index: (i32::MAX as u32) + 1,
            },
            WaitPolicy::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(book_err.code, ApiErrorCode::InvalidRequest);

    // 6. Full RequestAppraisal (facts_only: false) ignores AppraisalFactsSettled and waits for ObjectInspectionResult.
    let event_tx_clone = event_tx.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        let _ = event_tx_clone.send(ClientViewEvent::AppraisalFactsSettled { guid: mob_guid });
        tokio::time::sleep(Duration::from_millis(30)).await;
        let _ = event_tx_clone.send(ClientViewEvent::ObjectInspectionResult(
            ObjectInspectionResult {
                guid: mob_guid,
                outcome: ObjectInspectionOutcome::Rejected,
            },
        ));
    });
    let appraisal_res = engine
        .execute(
            ApiCommand::RequestAppraisal {
                guid: mob_guid,
                facts_only: false,
            },
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(2_000),
            },
        )
        .await
        .unwrap();
    assert!(appraisal_res.settled);
    let outcome = appraisal_res.outcome.expect("appraisal settlement outcome");
    match outcome {
        holtburger_live_api::types::CommandOutcome::Appraisal(appraisal) => {
            assert!(!appraisal.facts_only);
            assert_eq!(appraisal.status, AppraisalStatus::Rejected);
        }
        other => panic!("expected Appraisal command outcome, got {other:?}"),
    }

    // 7. SetCombatMode settles on CombatModeUpdated and Inventory settles on EntityFactsChanged.
    let event_tx_combat = event_tx.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(25)).await;
        let _ = event_tx_combat.send(ClientViewEvent::CombatModeUpdated {
            mode: holtburger_protocol::messages::combat::CombatMode::Melee,
        });
    });
    let mode_res = engine
        .execute(
            ApiCommand::SetCombatMode {
                mode: holtburger_live_api::types::CombatModeSpec::Melee,
            },
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(2_000),
            },
        )
        .await
        .unwrap();
    assert!(mode_res.settled);
    match mode_res.outcome.expect("combat mode outcome") {
        holtburger_live_api::types::CommandOutcome::CombatMode(cm) => {
            assert_eq!(cm.mode, "melee");
            assert!(cm.matched);
        }
        other => panic!("expected CombatMode outcome, got {other:?}"),
    }

    // Already-in-container inventory move settles immediately without timing out.
    let noop_inv = engine
        .execute(
            ApiCommand::Inventory(holtburger_core::client::inventory_plan::InventoryIntent {
                item: pack_item_guid,
                target: holtburger_core::client::inventory_plan::InventoryTarget::Container {
                    guid: player_guid,
                },
            }),
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(2_000),
            },
        )
        .await
        .unwrap();
    assert!(noop_inv.settled);
    match noop_inv.outcome.expect("inventory outcome") {
        holtburger_live_api::types::CommandOutcome::Inventory(inv) => {
            assert_eq!(inv.item, pack_item_guid);
            assert_eq!(inv.settled_by, "already-in-target");
        }
        other => panic!("expected Inventory outcome, got {other:?}"),
    }

    // Pausing automation must reject settling precheck commands (never short-circuit while paused).
    engine
        .runtime_handle()
        .send_user(holtburger_core::ClientCommand::SetAutomationPaused(true))
        .unwrap();
    // Wait until the runtime processes the user pause command.
    let _ = engine.runtime_handle().read(|_| ()).await;
    let paused_err = engine
        .execute(
            ApiCommand::SetCombatMode {
                mode: holtburger_live_api::types::CombatModeSpec::Peace,
            },
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(2_000),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(paused_err.code, ApiErrorCode::AutomationPaused);

    let _ = shutdown_tx.send(());
    task.abort();
}

#[tokio::test]
async fn start_server_does_not_deadlock_before_client_task_is_spawned() {
    let mut client =
        ClientRuntime::synthetic_in_world("pre_spawn_acct", Some("PreSpawnWorld".into()));
    let handle = client.create_handle();
    let discovery_dir = tempdir().unwrap();

    // Mirrors h3d startup, where `start_server` is awaited before `client` is spawned.
    let server = tokio::time::timeout(
        Duration::from_secs(2),
        start_server(
            handle,
            LiveApiServerConfig {
                client_kind: "h3d",
                port: 0,
                catalogs: None,
                ui: None,
                hud: None,
                discovery_dir: Some(discovery_dir.path().to_path_buf()),
                write_discovery: true,
            },
        ),
    )
    .await
    .expect("start_server must not block waiting for an unspawned client runtime")
    .expect("start_server should succeed");

    let discovery_path = server
        .discovery_path()
        .expect("discovery file written")
        .to_path_buf();

    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let task = tokio::spawn(client.run_synthetic(shutdown_rx));

    // Once the client loop runs, the background pump hydrates discovery metadata from the runtime.
    let mut hydrated = false;
    for _ in 0..40 {
        if let Ok(raw) = std::fs::read_to_string(&discovery_path)
            && let Ok(json) = serde_json::from_str::<Value>(&raw)
            && json["account"] == "pre_spawn_acct"
            && json["world"] == "PreSpawnWorld"
            && json["lifecycle"] == "entering-world"
        {
            hydrated = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        hydrated,
        "discovery metadata should hydrate once client starts; last contents: {:?}",
        std::fs::read_to_string(&discovery_path)
    );

    drop(server);
    let _ = shutdown_tx.send(());
    task.abort();
}

#[tokio::test]
async fn emit_user_message_delivers_on_automation_topic_even_when_paused() {
    let mut client = ClientRuntime::synthetic_in_world("acct", Some("TestWorld".into()));
    let handle = client.create_handle();
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let task = tokio::spawn(client.run_synthetic(shutdown_rx));

    let server = start_server(
        handle.clone(),
        LiveApiServerConfig {
            client_kind: "h3d",
            port: 0,
            catalogs: None,
            ui: None,
            hud: None,
            discovery_dir: None,
            write_discovery: false,
        },
    )
    .await
    .unwrap();

    handle.set_automation_paused(true).unwrap();
    let envelope = server
        .engine()
        .emit_user_message("Switch to fire wand".to_string());
    assert_eq!(envelope.topic, ApiEventTopic::Automation);
    assert_eq!(
        envelope.event,
        ApiEvent::UserMessage {
            text: "Switch to fire wand".to_string(),
        }
    );

    let http = reqwest::Client::new();
    let res = http
        .get(format!("{}/v1/events?topics=automation", server.base_url()))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let page: Value = res.json().await.unwrap();
    let events = page["events"].as_array().unwrap();
    assert!(
        events.iter().any(|ev| {
            ev["topic"] == "automation"
                && ev["event"]["kind"] == "user-message"
                && ev["event"]["text"] == "Switch to fire wand"
        }),
        "expected user-message event in automation topic; got {events:?}"
    );

    drop(server);
    let _ = shutdown_tx.send(());
    task.abort();
}

#[tokio::test]
async fn hud_entity_markers_waypoints_and_cues_work_while_paused_and_validate_inputs() {
    let fixture = spawn_synthetic_client();
    let hud = Arc::new(TestHudHook::default());
    let server = start_server(
        fixture.handle.clone(),
        LiveApiServerConfig {
            client_kind: "h3d",
            port: 0,
            catalogs: None,
            ui: Some(Arc::new(TestUiHook::default())),
            hud: Some(hud.clone()),
            discovery_dir: None,
            write_discovery: false,
        },
    )
    .await
    .unwrap();

    // Pause automation: passive h3d.hud feedback primitives must remain active.
    fixture.handle.set_automation_paused(true).unwrap();

    let http = reqwest::Client::new();
    let base = server.base_url();

    // 1. Entity-anchored callout marker succeeds with valid RGBA, GUID, and short label.
    let res = http
        .post(format!("{base}/v1/command"))
        .json(&serde_json::json!({
            "command": {
                "kind": "hud-upsert-markers",
                "markers": [{
                    "id": "boss-callout",
                    "namespace": "combat",
                    "color": [1.0, 0.2, 0.2, 0.95],
                    "ttlMs": 15000,
                    "geometry": {
                        "shape": "entity",
                        "guid": 0x8000_0042u32,
                        "label": "Kill 1st",
                        "beacon": true,
                        "throughWall": true
                    }
                }]
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(hud.markers.lock().unwrap().len(), 1);

    // Rotation-free WorldPoint markers with persistent `ttlMs: null`, default TTL, `lineWidth`, and `depthTest`.
    let spatial = http
        .post(format!("{base}/v1/command"))
        .json(&serde_json::json!({
            "command": {
                "kind": "hud-upsert-markers",
                "markers": [
                    {
                        "id": "puzzle-tile",
                        "namespace": "puzzle",
                        "ttlMs": null,
                        "geometry": {
                            "shape": "ring",
                            "position": { "landblockId": 0x8802_02C0u32, "coords": { "x": 224.0, "y": -16.5, "z": 0.15 } },
                            "radius": 1.2,
                            "lineWidth": 0.4,
                            "depthTest": false
                        }
                    },
                    {
                        "id": "puzzle-path",
                        "namespace": "puzzle",
                        "geometry": {
                            "shape": "polyline",
                            "points": [
                                { "landblockId": 0x8802_02ACu32, "coords": { "x": 221.0, "y": -16.5, "z": 0.15 } },
                                { "landblockId": 0x8802_02ACu32, "coords": { "x": 224.0, "y": -16.5, "z": 0.15 } },
                                { "landblockId": 0x8802_02C0u32, "coords": { "x": 239.0, "y": -16.5, "z": 0.15 } }
                            ],
                            "lineWidth": 6.0,
                            "depthTest": false
                        }
                    }
                ]
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(spatial.status(), StatusCode::OK);

    // Readback via `GET /v1/hud/markers` exposes capacity, TTL/persistent state, scopes, and residency.
    let markers_view: HudMarkersView = http
        .get(format!("{base}/v1/hud/markers"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(markers_view.capacity, MAX_API_MARKERS);
    assert_eq!(markers_view.markers.len(), 3);
    let tile_view = markers_view
        .markers
        .iter()
        .find(|m| m.id == "puzzle-tile")
        .unwrap();
    assert_eq!(tile_view.ttl_ms, None);
    assert_eq!(tile_view.remaining_ttl_ms, None);
    assert_eq!(tile_view.render_scopes, vec!["0x880202c0"]);
    assert!(!tile_view.resident);
    let path_view = markers_view
        .markers
        .iter()
        .find(|m| m.id == "puzzle-path")
        .unwrap();
    assert_eq!(path_view.ttl_ms, Some(DEFAULT_MARKER_TTL_MS));
    assert_eq!(path_view.render_scopes, vec!["0x880202ac", "0x880202c0"]);

    // WS/V8 `ApiQuery::HudMarkers` returns the exact same snapshot as `GET /v1/hud/markers`.
    let ws_markers: HudMarkersView =
        serde_json::from_value(server.engine().query(ApiQuery::HudMarkers).await.unwrap()).unwrap();
    assert_eq!(ws_markers, markers_view);

    // Unknown query parameters (e.g. `?after=` instead of `?since=`) fail loudly with 400 invalid_request.
    let bad_events = http
        .get(format!("{base}/v1/events?after=745&limit=50"))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_events.status(), StatusCode::BAD_REQUEST);
    let bad_events_body: Value = bad_events.json().await.unwrap();
    assert_eq!(bad_events_body["code"], "invalid_request");

    // Invalid marker cases: null GUID, out-of-range RGBA, empty namespace, multiline/oversized label,
    // unknown `rotation` on WorldPoint, out-of-range TTL / lineWidth.
    for bad_marker in [
        serde_json::json!({
            "id": "null-guid",
            "geometry": { "shape": "entity", "guid": 0 }
        }),
        serde_json::json!({
            "id": "empty-ns",
            "namespace": "   ",
            "geometry": { "shape": "entity", "guid": 0x8000_0042u32 }
        }),
        serde_json::json!({
            "id": "bad-color",
            "color": [1.5, 0.0, 0.0, 1.0],
            "geometry": { "shape": "entity", "guid": 0x8000_0042u32 }
        }),
        serde_json::json!({
            "id": "multiline",
            "geometry": { "shape": "entity", "guid": 0x8000_0042u32, "label": "line1\nline2" }
        }),
        serde_json::json!({
            "id": "too-long",
            "geometry": {
                "shape": "entity",
                "guid": 0x8000_0042u32,
                "label": "x".repeat(MAX_MARKER_LABEL_CHARS + 1)
            }
        }),
        serde_json::json!({
            "id": "zero-ttl",
            "ttlMs": 0,
            "geometry": { "shape": "entity", "guid": 0x8000_0042u32 }
        }),
        serde_json::json!({
            "id": "extra-rotation",
            "geometry": {
                "shape": "ring",
                "position": {
                    "landblockId": 0x8802_02C0u32,
                    "coords": { "x": 1.0, "y": 2.0, "z": 0.0 },
                    "rotation": { "w": 1.0, "x": 0.0, "y": 0.0, "z": 0.0 }
                }
            }
        }),
        serde_json::json!({
            "id": "bad-line-width",
            "geometry": {
                "shape": "polyline",
                "points": [
                    { "landblockId": 0x8802_02ACu32, "coords": { "x": 0.0, "y": 0.0, "z": 0.0 } },
                    { "landblockId": 0x8802_02ACu32, "coords": { "x": 1.0, "y": 0.0, "z": 0.0 } }
                ],
                "lineWidth": 0.0
            }
        }),
    ] {
        let bad = http
            .post(format!("{base}/v1/command"))
            .json(&serde_json::json!({
                "command": {
                    "kind": "hud-upsert-markers",
                    "markers": [bad_marker]
                }
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
        let body: Value = bad.json().await.unwrap();
        assert_eq!(body["code"], "invalid_request");
    }

    // 2. Waypoint readback, set via printed coords, indoor rejection, clear, and hud events.
    let initial: Value = http
        .get(format!("{base}/v1/hud/waypoint"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(initial["waypoint"].is_null());

    let set_res = http
        .post(format!("{base}/v1/command"))
        .json(&serde_json::json!({
            "command": {
                "kind": "hud-set-waypoint",
                "waypoint": {
                    "coords": "42.3N, 15.8E",
                    "label": "Dungeon Entrance"
                }
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(set_res.status(), StatusCode::OK);

    let after_set: Value = http
        .get(format!("{base}/v1/hud/waypoint"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after_set["waypoint"]["coords"], "42.3N, 15.8E");
    assert_eq!(after_set["waypoint"]["label"], "Dungeon Entrance");
    assert!(after_set["waypoint"]["position"]["landblockId"].is_u64());

    // Empty toast/print messages, empty clear namespace, and nonexistent selection GUID fail cleanly.
    for (bad_cmd, expected_status, expected_code) in [
        (
            serde_json::json!({ "kind": "hud-toast", "message": "   " }),
            StatusCode::BAD_REQUEST,
            "invalid_request",
        ),
        (
            serde_json::json!({ "kind": "ui-print", "message": "" }),
            StatusCode::BAD_REQUEST,
            "invalid_request",
        ),
        (
            serde_json::json!({ "kind": "hud-clear-markers", "namespace": "" }),
            StatusCode::BAD_REQUEST,
            "invalid_request",
        ),
        (
            serde_json::json!({ "kind": "set-selection", "guid": 999_999_999u32 }),
            StatusCode::NOT_FOUND,
            "not_found",
        ),
    ] {
        let resp = http
            .post(format!("{base}/v1/command"))
            .json(&serde_json::json!({ "command": bad_cmd }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), expected_status);
        let body: Value = resp.json().await.unwrap();
        assert_eq!(body["code"], expected_code);
    }

    // Indoor position is rejected cleanly.
    let indoor_res = http
        .post(format!("{base}/v1/command"))
        .json(&serde_json::json!({
            "command": {
                "kind": "hud-set-waypoint",
                "waypoint": {
                    "position": {
                        "landblockId": 0x0102_0105u32,
                        "coords": { "x": 1.0, "y": 2.0, "z": 0.0 }
                    }
                }
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(indoor_res.status(), StatusCode::BAD_REQUEST);

    // Clear waypoint with null.
    let clear_res = http
        .post(format!("{base}/v1/command"))
        .json(&serde_json::json!({
            "command": {
                "kind": "hud-set-waypoint",
                "waypoint": null
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(clear_res.status(), StatusCode::OK);

    let events: Value = http
        .get(format!("{base}/v1/events?topics=hud"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let hud_events = events["events"].as_array().unwrap();
    assert_eq!(hud_events.len(), 2);
    assert_eq!(hud_events[0]["topic"], "hud");
    assert_eq!(hud_events[0]["event"]["kind"], "waypoint-changed");
    assert_eq!(
        hud_events[0]["event"]["waypoint"]["label"],
        "Dungeon Entrance"
    );
    assert!(hud_events[1]["event"]["waypoint"].is_null());

    // 3. Audio attention cues (including "error" aligned with HudToastLevel) work while paused.
    for cue in ["alert", "error"] {
        let cue_res = http
            .post(format!("{base}/v1/command"))
            .json(&serde_json::json!({
                "command": { "kind": "hud-play-cue", "cue": cue }
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(cue_res.status(), StatusCode::OK);
    }
    assert_eq!(
        *hud.cues.lock().unwrap(),
        vec![HudAudioCue::Alert, HudAudioCue::Error]
    );

    // 4. OpenAPI advertises /v1/hud/waypoint.
    let openapi: Value = http
        .get(format!("{base}/v1/openapi.json"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(openapi["paths"]["/v1/hud/waypoint"].is_object());

    drop(server);
}

#[tokio::test]
async fn tui_without_hud_hook_rejects_waypoint_and_cue_with_unsupported_capability() {
    let fixture = spawn_synthetic_client();
    let server = start_server(
        fixture.handle.clone(),
        LiveApiServerConfig {
            client_kind: "tui",
            port: 0,
            catalogs: None,
            ui: None,
            hud: None,
            discovery_dir: None,
            write_discovery: false,
        },
    )
    .await
    .unwrap();

    let http = reqwest::Client::new();
    let base = server.base_url();

    let wp_get = http
        .get(format!("{base}/v1/hud/waypoint"))
        .send()
        .await
        .unwrap();
    assert_eq!(wp_get.status(), StatusCode::NOT_IMPLEMENTED);
    let body: Value = wp_get.json().await.unwrap();
    assert_eq!(body["code"], "unsupported_capability");

    let cue_post = http
        .post(format!("{base}/v1/command"))
        .json(&serde_json::json!({
            "command": { "kind": "hud-play-cue", "cue": "info" }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(cue_post.status(), StatusCode::NOT_IMPLEMENTED);
    let body: Value = cue_post.json().await.unwrap();
    assert_eq!(body["code"], "unsupported_capability");

    let status_get = http
        .get(format!("{base}/v1/hud/status"))
        .send()
        .await
        .unwrap();
    assert_eq!(status_get.status(), StatusCode::NOT_IMPLEMENTED);
    let body: Value = status_get.json().await.unwrap();
    assert_eq!(body["code"], "unsupported_capability");

    let status_post = http
        .post(format!("{base}/v1/command"))
        .json(&serde_json::json!({
            "command": { "kind": "hud-set-status", "content": "active" }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(status_post.status(), StatusCode::NOT_IMPLEMENTED);
    let body: Value = status_post.json().await.unwrap();
    assert_eq!(body["code"], "unsupported_capability");

    drop(server);
}

#[tokio::test]
async fn hud_status_panel_set_read_clear_events_and_validation() {
    let fixture = spawn_synthetic_client();
    let hud = Arc::new(TestHudHook::default());
    let server = start_server(
        fixture.handle.clone(),
        LiveApiServerConfig {
            client_kind: "h3d",
            port: 0,
            catalogs: None,
            ui: None,
            hud: Some(hud.clone()),
            discovery_dir: None,
            write_discovery: false,
        },
    )
    .await
    .unwrap();

    let http = reqwest::Client::new();
    let base = server.base_url();

    // Initially cleared.
    let initial: Value = http
        .get(format!("{base}/v1/hud/status"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(initial["status"].is_null());

    // Set with title and basic markdown body (including CRLF normalization).
    let set_resp = http
        .post(format!("{base}/v1/command"))
        .json(&serde_json::json!({
            "command": {
                "kind": "hud-set-status",
                "title": "  Quest Tracker  ",
                "content": "**Current:** Area 2\r\n- Pull lever\r\n1. Pick door"
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(set_resp.status(), StatusCode::OK);

    let after_set: Value = http
        .get(format!("{base}/v1/hud/status"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after_set["status"]["title"], "Quest Tracker");
    assert_eq!(
        after_set["status"]["content"],
        "**Current:** Area 2\n- Pull lever\n1. Pick door"
    );

    // WS/V8 `ApiQuery::HudStatus` returns the exact same payload as `GET /v1/hud/status`.
    let ws_status = server.engine().query(ApiQuery::HudStatus).await.unwrap();
    assert_eq!(ws_status, after_set);

    // Validation: title without content is rejected, empty content is rejected, oversized content is rejected.
    let title_only = http
        .post(format!("{base}/v1/command"))
        .json(&serde_json::json!({
            "command": { "kind": "hud-set-status", "title": "Oops" }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(title_only.status(), StatusCode::BAD_REQUEST);

    let empty_content = http
        .post(format!("{base}/v1/command"))
        .json(&serde_json::json!({
            "command": { "kind": "hud-set-status", "content": "   \n " }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(empty_content.status(), StatusCode::BAD_REQUEST);

    let control_chars = http
        .post(format!("{base}/v1/command"))
        .json(&serde_json::json!({
            "command": { "kind": "hud-set-status", "content": "bad\u{0007}bell" }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(control_chars.status(), StatusCode::BAD_REQUEST);

    let too_long = http
        .post(format!("{base}/v1/command"))
        .json(&serde_json::json!({
            "command": {
                "kind": "hud-set-status",
                "content": "a".repeat(MAX_STATUS_CONTENT_CHARS + 1)
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(too_long.status(), StatusCode::BAD_REQUEST);

    // Status updates remain allowed while automation is paused.
    fixture.handle.set_automation_paused(true).unwrap();
    let while_paused = http
        .post(format!("{base}/v1/command"))
        .json(&serde_json::json!({
            "command": { "kind": "hud-set-status", "content": "Paused readout" }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(while_paused.status(), StatusCode::OK);
    fixture.handle.set_automation_paused(false).unwrap();

    // Clearing omits content/title and emits status-changed with null.
    let clear_resp = http
        .post(format!("{base}/v1/command"))
        .json(&serde_json::json!({
            "command": { "kind": "hud-set-status" }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(clear_resp.status(), StatusCode::OK);

    let after_clear: Value = http
        .get(format!("{base}/v1/hud/status"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(after_clear["status"].is_null());

    // Events recorded set and clear on `hud` topic.
    let events: EventsPage = http
        .get(format!("{base}/v1/events?topics=hud"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let status_events: Vec<&ApiEvent> = events
        .events
        .iter()
        .map(|e| &e.event)
        .filter(|e| matches!(e, ApiEvent::StatusChanged { .. }))
        .collect();
    assert_eq!(status_events.len(), 3);

    // OpenAPI advertises /v1/hud/status.
    let openapi: Value = http
        .get(format!("{base}/v1/openapi.json"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(openapi["paths"]["/v1/hud/status"].is_object());

    drop(server);
}

#[tokio::test]
async fn jump_to_preview_command_settlement_and_self_airborne() {
    let fixture = spawn_synthetic_client();
    let server = start_server(
        fixture.handle.clone(),
        LiveApiServerConfig {
            client_kind: "h3d",
            port: 0,
            catalogs: None,
            ui: None,
            hud: None,
            discovery_dir: None,
            write_discovery: false,
        },
    )
    .await
    .unwrap();

    let http = reqwest::Client::new();
    let base = server.base_url();

    // 1. OpenAPI advertises JumpToPreview, jump-to, and SelfView.airborne.
    let openapi: Value = http
        .get(format!("{base}/v1/openapi.json"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let schemas = &openapi["components"]["schemas"];
    assert!(schemas["JumpToPreview"].is_object());
    assert!(schemas["JumpToPreview"]["properties"]["apexZ"].is_object());
    assert!(schemas["WalkableSurfacesPreview"].is_object());
    assert!(schemas["WalkableSurfaceView"]["properties"]["boundsMin"].is_object());
    assert!(schemas["WalkableSurfaceView"]["properties"]["boundsMax"].is_object());
    assert!(schemas["WalkableSurfaceJumpView"]["properties"]["reachable"].is_object());
    assert!(schemas["SelfView"]["properties"]["airborne"].is_object());
    assert!(schemas["SelfView"]["properties"]["jump"].is_object());

    // 2. GET /v1/self exposes `airborne: false` and `jump: null`.
    let self_view: Value = http
        .get(format!("{base}/v1/self"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(self_view["airborne"], false);
    assert!(self_view["jump"].is_null());

    // 3. POST /v1/preview jump-to validates bad inputs before hitting collision scene.
    let bad_power = http
        .post(format!("{base}/v1/preview"))
        .json(&serde_json::json!({
            "kind": "jump-to",
            "target": {
                "landblockId": 0xda55_0001u32,
                "coords": { "x": 10.0, "y": 20.0, "z": 0.0 },
                "rotation": { "w": 1.0, "x": 0.0, "y": 0.0, "z": 0.0 }
            },
            "power": 1.5
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_power.status(), StatusCode::BAD_REQUEST);

    let bad_landblock = http
        .post(format!("{base}/v1/preview"))
        .json(&serde_json::json!({
            "kind": "jump-to",
            "target": {
                "landblockId": 0u32,
                "coords": { "x": 10.0, "y": 20.0, "z": 0.0 },
                "rotation": { "w": 1.0, "x": 0.0, "y": 0.0, "z": 0.0 }
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_landblock.status(), StatusCode::BAD_REQUEST);

    // Without a resident collision scene, preview returns 501 unsupported_capability (world.spatial).
    let no_collision = http
        .post(format!("{base}/v1/preview"))
        .json(&serde_json::json!({
            "kind": "jump-to",
            "target": {
                "landblockId": 0xda55_0001u32,
                "coords": { "x": 10.0, "y": 20.0, "z": 0.0 },
                "rotation": { "w": 1.0, "x": 0.0, "y": 0.0, "z": 0.0 }
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(no_collision.status(), StatusCode::NOT_IMPLEMENTED);

    // 4. POST /v1/command jump-to with explicit power and wait.until = "settled"
    // runs through the real ClientRuntime physics tick, which rejects cleanly because the
    // synthetic fixture has no physical player body, and settles via TargetedJumpFinished.
    let target_pos = holtburger_common::position::WorldPosition::from_outdoor_frame(
        holtburger_common::Guid(0xda55_0001),
        holtburger_common::Vector3::new(114.0, 96.0, 0.0),
        holtburger_common::Quaternion::identity(),
    );

    let cmd_res = http
        .post(format!("{base}/v1/command"))
        .json(&serde_json::json!({
            "command": {
                "kind": "jump-to",
                "target": target_pos,
                "power": 0.8
            },
            "wait": { "until": "settled", "timeoutMs": 2000 }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(cmd_res.status(), StatusCode::OK);
    let body: Value = cmd_res.json().await.unwrap();
    assert_eq!(body["accepted"], true);
    assert_eq!(body["settled"], true);
    assert_eq!(body["timedOut"], false);
    assert_eq!(body["outcome"]["outcome"], "rejected-launch");
    assert_eq!(body["outcome"]["matchedTarget"], false);

    // 5. Verify `jump-finished` was recorded on the `movement` topic.
    let events: Value = http
        .get(format!("{base}/v1/events?topics=movement"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let jump_events: Vec<&Value> = events["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["event"]["kind"] == "jump-finished")
        .collect();
    assert_eq!(jump_events.len(), 1);
    assert_eq!(
        jump_events[0]["event"]["finished"]["outcome"],
        "rejected-launch"
    );

    // 6. Auto-solve jump-to (power omitted) while automation is paused returns 409 automation_paused.
    fixture
        .handle
        .send_user(holtburger_core::ClientCommand::SetAutomationPaused(true))
        .unwrap();
    let _ = fixture.handle.read(|_| ()).await;
    let paused_res = http
        .post(format!("{base}/v1/command"))
        .json(&serde_json::json!({
            "command": {
                "kind": "jump-to",
                "target": target_pos
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(paused_res.status(), StatusCode::CONFLICT);
    let paused_body: Value = paused_res.json().await.unwrap();
    assert_eq!(paused_body["code"], "automation_paused");

    drop(server);
}

#[tokio::test]
async fn entity_and_self_views_expose_runtime_body_and_authoritative_positions() {
    let mut client = ClientRuntime::synthetic_in_world("test_account", Some("Coldeve".into()));
    let player_guid = Guid(0x5000_0001);
    let remote_guid = Guid(0x8000_0099);
    let bag_item_guid = Guid(0x9000_0007);

    let player_auth = WorldPosition::from_outdoor_frame(
        Guid(0xda55_0001),
        Vector3::new(10.0, 20.0, 1.0),
        Default::default(),
    );
    let player_runtime = WorldPosition::from_outdoor_frame(
        Guid(0xda55_0001),
        Vector3::new(12.5, 20.0, 1.0),
        Default::default(),
    );
    let remote_auth = WorldPosition::from_outdoor_frame(
        Guid(0xda55_0001),
        Vector3::new(30.0, 40.0, 2.0),
        Default::default(),
    );
    let remote_body = WorldPosition::from_outdoor_frame(
        Guid(0xda55_0001),
        Vector3::new(22.0, 40.0, 1.0),
        Default::default(),
    );

    {
        let world = client.world_mut();
        world.seed_local_player_entity(player_guid, "TestBot", player_auth);
        world.set_local_player_runtime_pose(player_runtime);

        let mut remote = Entity::new(remote_guid, "RemoteWalker".into(), remote_auth);
        remote.flags = ObjectDescriptionFlag::PLAYER;
        world.add_entity(remote);
        assert!(world.scene.apply_runtime_body_pose(
            holtburger_world::SpatialBodyId::Entity(remote_guid),
            remote_body,
            holtburger_world::SpatialSampleMode::SimulatingVelocity,
        ));

        let mut bag_item = Entity::new(bag_item_guid, "Pyreal".into(), WorldPosition::default());
        bag_item.properties.iids.insert(
            holtburger_common::properties::PropertyInstanceId::Container,
            player_guid,
        );
        world.add_entity(bag_item);
    }

    let handle = client.create_handle();
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let task = tokio::spawn(client.run_synthetic(shutdown_rx));
    let engine = LiveApiEngine::start(
        handle,
        LiveApiEngineConfig {
            client_kind: "h3d",
            catalogs: None,
            ui: None,
            hud: None,
        },
    );

    let self_view = engine.self_state().await.unwrap();
    assert_eq!(self_view.position, Some(player_runtime));
    assert_eq!(self_view.authoritative_position, Some(player_auth));

    let remote_detail = engine.entity_detail(remote_guid, false).await.unwrap();
    assert_eq!(remote_detail.summary.position, remote_auth);
    assert_eq!(remote_detail.summary.body_position, Some(remote_body));

    let entities = engine.entities(Default::default()).await.unwrap();
    let remote_summary = entities.iter().find(|e| e.guid == remote_guid).unwrap();
    assert_eq!(remote_summary.position, remote_auth);
    assert_eq!(remote_summary.body_position, Some(remote_body));

    let player_summary = entities.iter().find(|e| e.guid == player_guid).unwrap();
    assert_eq!(player_summary.position, player_auth);
    assert_eq!(player_summary.body_position, Some(player_runtime));

    let item_summary = entities.iter().find(|e| e.guid == bag_item_guid).unwrap();
    assert_eq!(item_summary.body_position, None);

    let _ = shutdown_tx.send(());
    let _ = task.await;
}

#[tokio::test]
async fn attach_detach_reattach_preserves_engine_and_disconnects_ws() {
    use holtburger_live_api::{LiveApiServerBindConfig, attach_server};

    let mut client =
        ClientRuntime::synthetic_in_world("toggle_account", Some("ToggleWorld".into()));
    let player_guid = Guid(0x5000_0001);
    client.world_mut().seed_local_player_entity(
        player_guid,
        "ToggleHero",
        WorldPosition::default(),
    );

    let handle = client.create_handle();
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let task = tokio::spawn(client.run_synthetic(shutdown_rx));

    let engine = LiveApiEngine::start(
        handle,
        LiveApiEngineConfig {
            client_kind: "h3d",
            catalogs: None,
            ui: None,
            hud: None,
        },
    );
    let initial_msg = engine.emit_user_message("before attach".into());
    assert!(initial_msg.seq >= 1);

    let discovery_dir = tempdir().unwrap();
    let server = attach_server(
        engine.clone(),
        LiveApiServerBindConfig {
            port: 0,
            discovery_dir: Some(discovery_dir.path().to_path_buf()),
            write_discovery: true,
        },
    )
    .await
    .expect("first attach_server should succeed");
    let port = server.addr().port();
    let discovery_path = server
        .discovery_path()
        .expect("discovery file written")
        .to_path_buf();

    // Mid-session attach hydrates discovery metadata immediately.
    let mut hydrated = false;
    for _ in 0..40 {
        if let Ok(raw) = std::fs::read_to_string(&discovery_path)
            && let Ok(json) = serde_json::from_str::<Value>(&raw)
            && json["account"] == "toggle_account"
            && json["world"] == "ToggleWorld"
            && json["character"] == "ToggleHero"
        {
            hydrated = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        hydrated,
        "discovery metadata should hydrate on mid-session attach"
    );

    // End-to-end CLI discovery must probe the real localhost server and return enriched live facts.
    let discovered = holtburger_live_api::cli::discover_live_instances_in(discovery_dir.path())
        .await
        .expect("CLI discovery should succeed against live server");
    assert_eq!(discovered.instances.len(), 1);
    let instance = &discovered.instances[0];
    assert_eq!(instance.base_url, server.base_url());
    assert_eq!(instance.guide_url, format!("{}/", server.base_url()));
    assert_eq!(instance.account, "toggle_account");
    assert_eq!(instance.world.as_deref(), Some("ToggleWorld"));
    assert_eq!(instance.character.as_deref(), Some("ToggleHero"));

    // Connect a WebSocket client while attached.
    let (mut ws, _) = tokio_tungstenite::connect_async(server.ws_url())
        .await
        .expect("ws connect should succeed");

    // Dropping the server handle must delete discovery AND force-close the active WS connection.
    drop(server);
    assert!(
        !discovery_path.exists(),
        "discovery file must be removed when server detaches"
    );

    let ws_closed = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match ws.next().await {
                None | Some(Ok(WsMessage::Close(_))) | Some(Err(_)) => break true,
                Some(Ok(_)) => continue,
            }
        }
    })
    .await
    .expect("active WebSocket client must be closed on server detach");
    assert!(ws_closed);

    // Engine remains alive and preserves event sequence across detach/reattach.
    let while_detached = engine.emit_user_message("while detached".into());
    assert!(while_detached.seq > initial_msg.seq);

    // Reattaching on the exact same port works immediately after detach.
    let mut reattached = None;
    for _ in 0..20 {
        match attach_server(
            engine.clone(),
            LiveApiServerBindConfig {
                port,
                discovery_dir: Some(discovery_dir.path().to_path_buf()),
                write_discovery: true,
            },
        )
        .await
        {
            Ok(handle) => {
                reattached = Some(handle);
                break;
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(25)).await,
        }
    }
    let server2 = reattached.expect("reattaching on the same port should succeed");
    let http = reqwest::Client::new();
    let info: holtburger_live_api::ApiInfo = http
        .get(format!("{}/v1/info", server2.base_url()))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(info.latest_event_seq >= while_detached.seq);

    drop(server2);
    let _ = shutdown_tx.send(());
    let _ = task.await;
}

#[tokio::test]
async fn crafting_dx_fixes_inventory_previews_outcomes_and_settlement() {
    use holtburger_common::properties::{
        DamageType, InventoryEntryKind, PropertyInstanceId, Usable,
        WorldObjectPropertyAccessorsMut as _,
    };
    use holtburger_core::client::inventory_plan::{InventoryIntent, InventoryTarget};
    use holtburger_core::client::item_use::{ItemUseCompletion, ItemUseFinished};
    use holtburger_live_api::types::{
        AppraisalStatus, CommandOutcome, InspectionSubjectKind, ItemUseCapabilityView,
        ItemUseCompletionView,
    };
    use holtburger_protocol::errors::WeenieError;
    use holtburger_protocol::messages::object::types::WeaponProfile;
    use holtburger_protocol::messages::{
        ChatMessageType, ChatMessageTypeId, GameEvent, GameEventMessage, GameMessage,
        InventoryPutObjInContainerEventData, ViewContentsEventData,
    };
    use holtburger_world::inspection::{
        InspectionContext, ObjectInspection, ObjectInspectionOutcome, ObjectInspectionResult,
    };

    let mut client = ClientRuntime::synthetic_in_world("craft_account", Some("ACEmulator".into()));
    let player_guid = Guid(0x5000_0001);
    let alembic_guid = Guid(0x8000_1001);
    let turpeth_guid = Guid(0x8000_1002);
    let removed_tombstone_guid = Guid(0x8000_1003);
    let arrow_guid = Guid(0x8000_1004);
    let arrowheads_guid = Guid(0x8000_1005);
    let split_stack_guid = Guid(0x8000_1006);

    let place_in_player = |world: &mut holtburger_world::WorldState, item_guid: Guid, slot: u32| {
        let _ = world.handle_message(&GameMessage::GameEvent(Box::new(GameEventMessage {
            target: player_guid,
            sequence: slot,
            event: GameEvent::InventoryPutObjInContainer(Box::new(
                InventoryPutObjInContainerEventData {
                    item_guid,
                    container_guid: player_guid,
                    slot,
                    container_type: InventoryEntryKind::Item,
                },
            )),
        })));
        let _ = world.handle_message(&GameMessage::PublicUpdatePropertyInstanceId(Box::new(
            holtburger_protocol::messages::PublicUpdatePropertyInstanceIdData {
                sequence: slot as u8,
                property: PropertyInstanceId::Container as u32,
                guid: item_guid,
                value: player_guid,
            },
        )));
    };

    {
        let world = client.world_mut();
        world.player.guid = player_guid;
        let mut player = Entity::new(player_guid, "+DemoGuy".into(), WorldPosition::default());
        player.flags = ObjectDescriptionFlag::PLAYER;
        player.set_int_prop(PropertyInt::ItemType, ItemType::CREATURE.bits() as i32);
        player.set_int_prop(PropertyInt::ItemsCapacity, 102);
        world.entities.insert(player);
        let _ = world.handle_message(&GameMessage::GameEvent(Box::new(GameEventMessage {
            target: player_guid,
            sequence: 0,
            event: GameEvent::ViewContents(Box::new(ViewContentsEventData {
                container: player_guid,
                items: Vec::new(),
            })),
        })));

        let mut alembic = Entity::new(alembic_guid, "Alembic".into(), WorldPosition::default());
        alembic.wcid = Some(4747);
        alembic.set_int_prop(
            PropertyInt::ItemType,
            ItemType::CRAFT_ALCHEMY_INTERMEDIATE.bits() as i32,
        );
        alembic.set_int_prop(
            PropertyInt::ItemUseable,
            Usable::SOURCE_CONTAINED_TARGET_CONTAINED.bits() as i32,
        );
        alembic.set_int_prop(
            PropertyInt::TargetType,
            ItemType::SPELL_COMPONENTS.bits() as i32,
        );
        world.entities.insert(alembic);
        place_in_player(world, alembic_guid, 0);

        let mut turpeth = Entity::new(turpeth_guid, "Turpeth".into(), WorldPosition::default());
        turpeth.wcid = Some(762);
        turpeth.set_int_prop(
            PropertyInt::ItemType,
            ItemType::SPELL_COMPONENTS.bits() as i32,
        );
        turpeth.set_int_prop(PropertyInt::ItemUseable, Usable::NO.bits() as i32);
        turpeth.set_int_prop(PropertyInt::StackSize, 5);
        turpeth.set_int_prop(PropertyInt::MaxStackSize, 100);
        world.entities.insert(turpeth);
        place_in_player(world, turpeth_guid, 1);

        let mut removed_tombstone = Entity::new(
            removed_tombstone_guid,
            "Consumed Infusion".into(),
            WorldPosition::default(),
        );
        removed_tombstone.wcid = Some(4749);
        removed_tombstone.set_int_prop(
            PropertyInt::ItemType,
            ItemType::CRAFT_ALCHEMY_INTERMEDIATE.bits() as i32,
        );
        removed_tombstone.set_int_prop(PropertyInt::StackSize, 1);
        removed_tombstone.set_int_prop(PropertyInt::MaxStackSize, 100);
        world.entities.insert(removed_tombstone);
        place_in_player(world, removed_tombstone_guid, 2);
        // Simulate InventoryRemoveObject: entity remains in raw world.entities as a 25s tombstone,
        // but must immediately disappear from Live API visible reads (/v1/entities, /v1/entities/{guid}).
        let _ = world.handle_message(&GameMessage::InventoryRemoveObject(Box::new(
            holtburger_protocol::messages::InventoryRemoveObjectData {
                object_guid: removed_tombstone_guid,
            },
        )));

        let mut arrow = Entity::new(
            arrow_guid,
            "Greater Fire Arrow".into(),
            WorldPosition::default(),
        );
        arrow.wcid = Some(5305);
        arrow.set_int_prop(
            PropertyInt::ItemType,
            ItemType::MISSILE_WEAPON.bits() as i32,
        );
        arrow.set_int_prop(PropertyInt::StackSize, 100);
        arrow.set_int_prop(PropertyInt::MaxStackSize, 1000);
        arrow.weapon_profile = Some(WeaponProfile {
            damage_type: DamageType::FIRE.bits(),
            weapon_time: 0,
            weapon_skill: 47,
            damage: 25,
            damage_variance: 0.25,
            damage_mod: 1.0,
            weapon_length: 0.0,
            max_velocity: 0.0,
            weapon_offense: 1.0,
            max_velocity_estimated: 0,
        });
        world.entities.insert(arrow);
        place_in_player(world, arrow_guid, 3);

        let mut arrowheads = Entity::new(
            arrowheads_guid,
            "Bundle of Arrowheads".into(),
            WorldPosition::default(),
        );
        arrowheads.wcid = Some(4586);
        arrowheads.set_int_prop(
            PropertyInt::ItemType,
            ItemType::CRAFT_FLETCHING_INTERMEDIATE.bits() as i32,
        );
        arrowheads.set_int_prop(PropertyInt::StackSize, 10);
        arrowheads.set_int_prop(PropertyInt::MaxStackSize, 100);
        world.entities.insert(arrowheads);
        place_in_player(world, arrowheads_guid, 4);

        let mut split_stack = Entity::new(
            split_stack_guid,
            "Bundle of Arrowheads".into(),
            WorldPosition::default(),
        );
        split_stack.wcid = Some(4586);
        split_stack.set_int_prop(
            PropertyInt::ItemType,
            ItemType::CRAFT_FLETCHING_INTERMEDIATE.bits() as i32,
        );
        split_stack.set_int_prop(PropertyInt::StackSize, 5);
        split_stack.set_int_prop(PropertyInt::MaxStackSize, 100);
        world.entities.insert(split_stack);
        place_in_player(world, split_stack_guid, 5);
    }

    let (inspection, arrowheads_facts) = {
        let world = client.world_mut();
        let inspection = ObjectInspection::from_entity(
            world.entities.get(arrow_guid).unwrap(),
            InspectionContext::new(&world.character_titles),
        )
        .expect("build arrow inspection");
        let facts = world
            .client_entity_facts(arrowheads_guid)
            .unwrap()
            .expect("arrowheads facts");
        (inspection, facts)
    };

    let handle = client.create_handle();
    let event_tx = client.view_event_sender();
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let task = tokio::spawn(client.run_synthetic(shutdown_rx));

    // Publish the fixture's baseline before the engine starts observing inventory updates.
    handle
        .send_user_acknowledged(holtburger_core::ClientCommand::RequestCurrentApplicationState)
        .await
        .unwrap();

    let engine = LiveApiEngine::start(
        handle,
        LiveApiEngineConfig {
            client_kind: "h3d",
            catalogs: None,
            ui: None,
            hud: None,
        },
    );

    // 1. GET /v1/inventory returns rich InventoryItemView summaries (no N+1 lookups).
    let inv = engine.inventory().await.unwrap();
    let main_pack = inv
        .containers
        .iter()
        .find(|c| c.guid == player_guid)
        .expect("player main container");
    let turpeth_item = main_pack
        .items
        .iter()
        .find(|i| i.guid == turpeth_guid)
        .expect("turpeth summary in inventory");
    assert_eq!(turpeth_item.name, "Turpeth");
    assert_eq!(turpeth_item.wcid, Some(762));
    assert_eq!(turpeth_item.container, player_guid);
    assert_eq!(
        turpeth_item.slot_kind,
        holtburger_live_api::InventorySlotKind::Item
    );
    assert!(main_pack.used_item_slots >= 1);
    assert_eq!(main_pack.used_pack_slots, 0);
    assert_eq!(turpeth_item.stack_count, Some(5));
    assert_eq!(turpeth_item.max_stack_size, Some(100));
    assert_eq!(
        turpeth_item.use_capability,
        ItemUseCapabilityView::Unsupported
    );

    // 1b. Consumed InventoryRemoveObject tombstones must never leak into /v1/entities or /v1/entities/{guid}.
    let visible_entities = engine
        .entities(holtburger_live_api::types::EntityFilter::default())
        .await
        .unwrap();
    assert!(
        visible_entities
            .iter()
            .all(|e| e.guid != removed_tombstone_guid),
        "25s InventoryRemoveObject tombstone must not appear in GET /v1/entities"
    );
    let tombstone_err = engine
        .entity_detail(removed_tombstone_guid, false)
        .await
        .unwrap_err();
    assert_eq!(tombstone_err.code, ApiErrorCode::NotFound);

    // 2. POST /v1/preview item-use-target surfaces rejection reasons cleanly.
    let bad_guid_preview = engine
        .preview(ApiPreviewRequest::ItemUseTarget {
            source: Guid(999_999_999),
            target: turpeth_guid,
        })
        .await
        .unwrap();
    let ApiPreviewResponse::ItemUseTarget(bad_guid) = bad_guid_preview else {
        panic!("expected ItemUseTarget preview");
    };
    assert!(!bad_guid.eligible);
    assert_eq!(
        bad_guid.reason.as_deref(),
        Some("Source item is unavailable.")
    );

    let ok_preview = engine
        .preview(ApiPreviewRequest::ItemUseTarget {
            source: alembic_guid,
            target: turpeth_guid,
        })
        .await
        .unwrap();
    let ApiPreviewResponse::ItemUseTarget(ok_target) = ok_preview else {
        panic!("expected ItemUseTarget preview");
    };
    assert!(ok_target.eligible);
    assert_eq!(ok_target.reason, None);

    // 3. WeaponProfileView decodes damageTypes alongside raw damageType.
    let arrow_detail = engine.entity_detail(arrow_guid, false).await.unwrap();
    let wp = arrow_detail.weapon_profile.expect("arrow weaponProfile");
    assert_eq!(wp.damage_type, DamageType::FIRE.bits());
    assert_eq!(wp.damage_types, vec!["fire".to_string()]);

    // 4. AppraisalCompleted flattens details (no details.details) & decodes damageTypes/itemTypes.
    let seq_before = engine.event_log().latest_seq();
    let _ = event_tx.send(ClientViewEvent::ObjectInspectionResult(
        ObjectInspectionResult {
            guid: arrow_guid,
            outcome: ObjectInspectionOutcome::Ready {
                inspection: Box::new(inspection),
            },
        },
    ));
    let page = engine.event_log().poll(seq_before, None, 10, 500).await;
    let ready_inspection = page
        .events
        .iter()
        .find_map(|env| match &env.event {
            ApiEvent::AppraisalCompleted {
                guid,
                status: AppraisalStatus::Ready,
                inspection: Some(view),
                ..
            } if *guid == arrow_guid => Some(view.clone()),
            _ => None,
        })
        .expect("ready AppraisalCompleted event");
    assert_eq!(ready_inspection.kind, InspectionSubjectKind::Item);
    assert!(
        ready_inspection.details.get("details").is_none(),
        "flattened inspection must not double-nest details.details"
    );
    assert_eq!(
        ready_inspection.details["weapon"]["damageTypes"],
        serde_json::json!(["fire"])
    );
    assert_eq!(
        ready_inspection.details["artwork"]["itemTypes"],
        serde_json::json!(["missile-weapon"])
    );

    // 5. inventory split settles and reports createdItem (run before UseItem since synthetic
    //    UseItem leaves active_busy_operation armed without a real UseDone wire packet).
    let tx_split = event_tx.clone();
    let split_entity = Entity::new(
        split_stack_guid,
        "Bundle of Arrowheads".into(),
        WorldPosition::default(),
    );
    let split_handle = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        let _ = tx_split.send(ClientViewEvent::EntitySpawned {
            entity: Box::new(split_entity),
        });
        let mut updated_arrowheads = arrowheads_facts;
        if let holtburger_world::entity_facts::EntityDescription::Known {
            ref mut stack_count,
            ..
        } = updated_arrowheads.description
        {
            *stack_count = Some(5);
        }
        let _ = tx_split.send(ClientViewEvent::EntityFactsChanged(
            holtburger_core::client::entity_facts::ClientEntityDelta {
                projectile_supply: None,
                player: None,
                world_container: None,
                upserts: vec![updated_arrowheads],
                removed: Vec::new(),
            },
        ));
    });
    let split_resp = engine
        .execute(
            ApiCommand::Inventory(InventoryIntent {
                item: arrowheads_guid,
                target: InventoryTarget::Split {
                    amount: 5,
                    container: Some(player_guid),
                },
            }),
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(2_000),
            },
        )
        .await
        .unwrap();
    split_handle.await.unwrap();
    assert!(split_resp.settled);
    let Some(CommandOutcome::Inventory(ref split_outcome)) = split_resp.outcome else {
        panic!("expected Inventory outcome, got {:?}", split_resp.outcome);
    };
    assert_eq!(
        serde_json::to_value(split_resp.outcome.as_ref().unwrap()).unwrap()["kind"],
        "inventory"
    );
    assert_eq!(split_outcome.item, arrowheads_guid);
    assert_eq!(
        split_outcome.settled_by, "updated",
        "unexpected split rejection: {:?}",
        split_outcome.error
    );
    assert_eq!(split_outcome.source_stack_count, Some(10));
    let created = split_outcome
        .created_item
        .as_ref()
        .expect("split createdItem view");
    assert_eq!(created.guid, split_stack_guid);
    assert_eq!(created.container, player_guid);
    assert_eq!(created.stack_count, Some(5));

    // 6. ChatMessageType::Craft maps to channel "craft", use-item settles with discriminated
    //    `kind: "item-use"` + null weenieError on None + craft messages, and does not emit
    //    spurious SpellCastTargetUpdated events.
    let tx_use = event_tx.clone();
    let use_handle = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        let _ = tx_use.send(ClientViewEvent::ServerMessage {
            message: "You make a fire infusion.".into(),
            chat_type: ChatMessageTypeId::from(ChatMessageType::Craft),
            combat_outcome: None,
        });
        let _ = tx_use.send(ClientViewEvent::ItemUseFinished(ItemUseFinished {
            sequence: 1,
            outcome: ItemUseCompletion::Completed {
                error: WeenieError::None,
                message: "None.".into(),
            },
        }));
    });
    let seq_before_use = engine.event_log().latest_seq();
    let use_resp = engine
        .execute(
            ApiCommand::UseItem {
                source: alembic_guid,
                target: Some(turpeth_guid),
            },
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(2_000),
            },
        )
        .await
        .unwrap();
    use_handle.await.unwrap();
    assert!(use_resp.settled);
    let Some(CommandOutcome::ItemUse(ref item_use)) = use_resp.outcome else {
        panic!("expected ItemUse outcome, got {:?}", use_resp.outcome);
    };
    let item_use_json = serde_json::to_value(use_resp.outcome.as_ref().unwrap()).unwrap();
    assert_eq!(item_use_json["kind"], "item-use");
    assert_eq!(item_use_json["spawnedItems"], serde_json::json!([]));
    assert_eq!(item_use_json["updatedItems"], serde_json::json!([]));
    assert_eq!(item_use_json["removedItems"], serde_json::json!([]));
    assert_eq!(
        item_use.completion,
        ItemUseCompletionView::Completed {
            weenie_error: None,
            error_message: None,
        }
    );
    assert_eq!(item_use.messages, vec!["You make a fire infusion."]);
    assert!(item_use.updated_items.is_empty());
    assert!(item_use.removed_items.is_empty());

    let craft_page = engine.event_log().read_since(seq_before_use, None, 20);
    assert!(craft_page.events.iter().any(|env| matches!(
        &env.event,
        ApiEvent::Chat { channel, message, .. }
            if channel == "craft" && message == "You make a fire infusion."
    )));
    assert!(
        !craft_page
            .events
            .iter()
            .any(|env| matches!(env.event, ApiEvent::SpellCastTargetUpdated { .. })),
        "non-spell crafting use-item must not emit spurious SpellCastTargetUpdated events"
    );

    // 7. A second `use-item` submitted while the synthetic client's first guarded use is still
    //    holding `active_busy_operation` fails fast with `ItemUseCompletionView::Rejected` instead
    //    of timing out.
    let rejected_use = engine
        .execute(
            ApiCommand::UseItem {
                source: alembic_guid,
                target: Some(turpeth_guid),
            },
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(2_000),
            },
        )
        .await
        .unwrap();
    assert!(rejected_use.settled);
    assert!(matches!(
        rejected_use.outcome,
        Some(CommandOutcome::ItemUse(ref outcome))
            if matches!(outcome.completion, ItemUseCompletionView::Rejected { .. })
    ));

    // Non-None WeenieError projects cleanly without stringifying None.
    let seq_before_err = engine.event_log().latest_seq();
    let _ = event_tx.send(ClientViewEvent::ItemUseFinished(ItemUseFinished {
        sequence: 99,
        outcome: ItemUseCompletion::Completed {
            error: WeenieError::YoureTooBusy,
            message: "You're too busy!".into(),
        },
    }));
    let err_page = engine.event_log().poll(seq_before_err, None, 10, 500).await;
    assert!(err_page.events.iter().any(|env| matches!(
        &env.event,
        ApiEvent::ItemUseFinished {
            sequence: 99,
            outcome: ItemUseCompletionView::Completed {
                weenie_error: Some(err),
                error_message: Some(msg),
            },
        } if err == "YoureTooBusy" && msg == "You're too busy!"
    )));

    let _ = shutdown_tx.send(());
    let _ = task.await;
}

#[tokio::test]
async fn auto_merge_container_settles_and_emits_inventory_event() {
    use holtburger_common::properties::{
        InventoryEntryKind, ItemType, ObjectDescriptionFlag, PropertyInstanceId, PropertyInt,
        WorldObjectPropertyAccessorsMut as _,
    };
    use holtburger_core::client::container_auto_merge::{
        AutoMergeOutcome as CoreAutoMergeOutcome, AutoMergeResult,
    };
    use holtburger_live_api::types::{AutoMergeStatus, CommandOutcome};
    use holtburger_protocol::messages::{
        GameEvent, GameEventMessage, GameMessage, InventoryPutObjInContainerEventData,
        ViewContentsEventData,
    };

    let mut client = ClientRuntime::synthetic_in_world("merge_account", Some("ACEmulator".into()));
    let player_guid = Guid(0x5000_0001);
    {
        let world = client.world_mut();
        world.player.guid = player_guid;
        let mut player = holtburger_world::entity::Entity::new(
            player_guid,
            "Merger".into(),
            holtburger_common::position::WorldPosition::default(),
        );
        player.flags = ObjectDescriptionFlag::PLAYER;
        player.set_int_prop(PropertyInt::ItemType, ItemType::CREATURE.bits() as i32);
        player.set_int_prop(PropertyInt::ItemsCapacity, 102);
        world.entities.insert(player);
        let _ = world.handle_message(&GameMessage::GameEvent(Box::new(GameEventMessage {
            target: player_guid,
            sequence: 0,
            event: GameEvent::ViewContents(Box::new(ViewContentsEventData {
                container: player_guid,
                items: Vec::new(),
            })),
        })));
        for (slot, guid) in [(0u32, Guid(0x8000_2001)), (1u32, Guid(0x8000_2002))] {
            let mut stack = holtburger_world::entity::Entity::new(
                guid,
                "Bundle of Arrowheads".into(),
                holtburger_common::position::WorldPosition::default(),
            );
            stack.wcid = Some(4586);
            stack.set_int_prop(
                PropertyInt::ItemType,
                ItemType::CRAFT_FLETCHING_INTERMEDIATE.bits() as i32,
            );
            stack.set_int_prop(PropertyInt::StackSize, 5);
            stack.set_int_prop(PropertyInt::MaxStackSize, 100);
            stack.set_iid_prop(PropertyInstanceId::Container, player_guid);
            world.entities.insert(stack);
            let _ = world.handle_message(&GameMessage::GameEvent(Box::new(GameEventMessage {
                target: player_guid,
                sequence: slot + 1,
                event: GameEvent::InventoryPutObjInContainer(Box::new(
                    InventoryPutObjInContainerEventData {
                        item_guid: guid,
                        container_guid: player_guid,
                        slot,
                        container_type: InventoryEntryKind::Item,
                    },
                )),
            })));
        }
    }
    let handle = client.create_handle();
    let event_tx = client.view_event_sender();
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let task = tokio::spawn(client.run_synthetic(shutdown_rx));

    handle
        .send_user_acknowledged(holtburger_core::ClientCommand::RequestCurrentApplicationState)
        .await
        .unwrap();

    let engine = LiveApiEngine::start(
        handle,
        LiveApiEngineConfig {
            client_kind: "h3d",
            catalogs: None,
            ui: None,
            hud: None,
        },
    );

    let seq_before_merge = engine.event_log().latest_seq();
    let tx_merge = event_tx.clone();
    let merge_handle = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        let _ = tx_merge.send(ClientViewEvent::AutoMergeFinished(AutoMergeResult {
            slots_freed: 1,
            outcome: CoreAutoMergeOutcome::Completed { changed: true },
        }));
    });
    let merge_resp = engine
        .execute(
            ApiCommand::AutoMergeContainer {
                container: player_guid,
            },
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(2_000),
            },
        )
        .await
        .unwrap();
    merge_handle.await.unwrap();
    assert!(merge_resp.settled);
    let Some(CommandOutcome::AutoMerge(ref merge_outcome)) = merge_resp.outcome else {
        panic!("expected AutoMerge outcome, got {:?}", merge_resp.outcome);
    };
    assert_eq!(
        serde_json::to_value(merge_resp.outcome.as_ref().unwrap()).unwrap()["kind"],
        "auto-merge"
    );
    assert_eq!(merge_outcome.status, AutoMergeStatus::Completed);
    assert_eq!(merge_outcome.slots_freed, 1);
    assert_eq!(merge_outcome.changed, Some(true));
    assert_eq!(merge_outcome.reason, None);

    let merge_page = engine.event_log().read_since(seq_before_merge, None, 10);
    assert!(merge_page.events.iter().any(|env| {
        env.topic == ApiEventTopic::Inventory
            && matches!(env.event, ApiEvent::AutoMergeFinished { .. })
    }));

    let _ = shutdown_tx.send(());
    let _ = task.await;
}

#[tokio::test]
async fn schema_endpoints_inline_facts_toast_cue_and_corpse_refusal() {
    use holtburger_common::position::WorldPosition;
    use holtburger_common::properties::{
        ObjectDescriptionFlag, PhysicsState, PropertyBool, PropertyFloat, PropertyInt,
        WorldObjectPropertyAccessorsMut as _,
    };
    use holtburger_core::client::types::{BusyOperationKind, BusyOperationResult};
    use holtburger_live_api::hooks::HudToastLevel;
    use holtburger_live_api::types::{CommandOutcome, LifecyclePhase};
    use holtburger_protocol::errors::WeenieError;
    use holtburger_world::entity::Entity;
    use holtburger_world::{EntityPhysicsRuntimeState, resolve_effective_entity_physics_state};

    let mut client = ClientRuntime::synthetic_in_world("acct", Some("TestWorld".into()));
    let player_guid = Guid(0x5000_0001);
    let tall_lich_guid = Guid(0x8000_0701);
    let closed_door_guid = Guid(0x8000_0702);
    let open_door_guid = Guid(0x8000_0703);
    let corpse_guid = Guid(0x8000_0704);
    let pos = WorldPosition {
        landblock_id: Guid(0x7211_0001),
        coords: holtburger_common::Vector3::new(10.0, 10.0, 100.0),
        rotation: holtburger_common::Quaternion::identity(),
    };
    {
        let world = client.world_mut();
        world.player.guid = player_guid;
        world
            .entities
            .insert(Entity::new(player_guid, "Hero".into(), pos));

        let mut tall_lich = Entity::new(tall_lich_guid, "Lich".into(), pos);
        tall_lich
            .properties
            .set_float_prop(PropertyFloat::DefaultScale, 1.1);
        world.entities.insert(tall_lich);

        let mut closed_door = Entity::new(closed_door_guid, "Iron Door".into(), pos);
        closed_door.flags = ObjectDescriptionFlag::DOOR;
        // Stale appraised `PropertyBool::Open = true` must not override live solid collision.
        closed_door
            .properties
            .set_bool_prop(PropertyBool::Open, true);
        closed_door.physics = EntityPhysicsRuntimeState::reconciled(
            resolve_effective_entity_physics_state(PhysicsState::empty()),
        );
        world.entities.insert(closed_door);

        let mut open_door = Entity::new(open_door_guid, "Open Door".into(), pos);
        open_door.flags = ObjectDescriptionFlag::DOOR;
        // Stale appraised `PropertyBool::Open = false` must not override live ethereal state.
        open_door
            .properties
            .set_bool_prop(PropertyBool::Open, false);
        open_door.physics = EntityPhysicsRuntimeState::reconciled(
            resolve_effective_entity_physics_state(PhysicsState::ETHEREAL),
        );
        world.entities.insert(open_door);

        let mut corpse = Entity::new(corpse_guid, "Corpse of High Acolyte".into(), pos);
        corpse.flags = ObjectDescriptionFlag::CORPSE
            | ObjectDescriptionFlag::STUCK
            | ObjectDescriptionFlag::ATTACKABLE
            | ObjectDescriptionFlag::OPENABLE;
        corpse.properties.set_int_prop(
            PropertyInt::ItemType,
            holtburger_common::properties::ItemType::CONTAINER.bits() as i32,
        );
        corpse
            .properties
            .set_int_prop(PropertyInt::ItemsCapacity, 102);
        world.entities.insert(corpse);
    }

    let handle = client.create_handle();
    let event_tx = client.view_event_sender();
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let task = tokio::spawn(client.run_synthetic(shutdown_rx));

    let hud = Arc::new(TestHudHook::default());
    let server = start_server(
        handle.clone(),
        LiveApiServerConfig {
            client_kind: "h3d",
            port: 0,
            catalogs: None,
            ui: None,
            hud: Some(hud.clone()),
            discovery_dir: None,
            write_discovery: false,
        },
    )
    .await
    .unwrap();
    let http = reqwest::Client::new();
    let base = server.base_url();

    // 1. Unified lifecycle string on /v1/info alongside detailed lifecycleDetail.
    let info: holtburger_live_api::ApiInfo = http
        .get(format!("{base}/v1/info"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(info.lifecycle, LifecyclePhase::InWorld);
    assert_eq!(
        info.lifecycle_detail,
        holtburger_live_api::LifecyclePhaseView::InWorld
    );

    // 2. Single-schema inspection endpoints (`GET /v1/schemas` and `GET /v1/schema/{name}`).
    let schema_names: Vec<String> = http
        .get(format!("{base}/v1/schemas"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(schema_names.contains(&"CharacterSheetView".to_string()));
    assert!(schema_names.contains(&"ResolvedEnchantments".to_string()));
    assert!(schema_names.contains(&"ContractsSnapshot".to_string()));
    assert!(schema_names.contains(&"ApiPreviewResponse".to_string()));

    let sheet_schema: Value = http
        .get(format!("{base}/v1/schema/charactersheetview"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(sheet_schema["properties"]["skills"].is_object());

    let missing_schema = http
        .get(format!("{base}/v1/schema/DoesNotExist"))
        .send()
        .await
        .unwrap();
    assert_eq!(missing_schema.status(), StatusCode::NOT_FOUND);

    // 3. `GET /v1/entities?includeFacts=true` populates facts inline, exposes non-default scale,
    // and derives pre-appraisal door `isOpen` from `!blocksMovement`.
    let entities: Vec<holtburger_live_api::EntitySummary> = http
        .get(format!("{base}/v1/entities?includeFacts=true"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let lich = entities
        .iter()
        .find(|e| e.guid == tall_lich_guid)
        .expect("tall lich present");
    assert!((lich.scale.expect("non-default scale exposed") - 1.1).abs() < 1e-4);
    assert!(lich.facts.is_some());

    let closed_door = entities
        .iter()
        .find(|e| e.guid == closed_door_guid)
        .expect("closed door present");
    assert_eq!(closed_door.scale, None);
    let closed_facts = closed_door.facts.as_ref().expect("inline door facts");
    assert!(closed_facts.blocks_movement);
    assert_eq!(closed_facts.is_open, Some(false));

    let open_door = entities
        .iter()
        .find(|e| e.guid == open_door_guid)
        .expect("open door present");
    let open_facts = open_door.facts.as_ref().expect("inline open door facts");
    assert!(!open_facts.blocks_movement);
    assert_eq!(open_facts.is_open, Some(true));

    // Corpses advertise `category: "corpse"` and are queryable via `?category=corpse` without
    // requiring `includeFacts=true`.
    let corpses: Vec<holtburger_live_api::EntitySummary> = http
        .get(format!("{base}/v1/entities?category=corpse"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(corpses.len(), 1);
    assert_eq!(corpses[0].guid, corpse_guid);
    assert_eq!(corpses[0].category, "corpse");
    assert!(corpses[0].facts.is_none());

    // 4. `hud-toast` with optional `cue` dispatches both toast and audio cue in one command.
    let toast_resp = server
        .engine()
        .execute(
            ApiCommand::HudToast(HudToastRequest {
                message: "Vault unlocked!".into(),
                level: HudToastLevel::Success,
                cue: Some(HudAudioCue::Success),
            }),
            WaitPolicy::default(),
        )
        .await
        .unwrap();
    assert!(toast_resp.accepted);
    assert_eq!(hud.toasts.lock().unwrap().len(), 1);
    assert_eq!(*hud.cues.lock().unwrap(), vec![HudAudioCue::Success]);

    // 5. `use-entity` on a closed corpse refused by the server settles with `succeeded: false`,
    // `openedContainer: false`, and the server refusal message.
    let engine = server.engine().clone();
    let use_task = tokio::spawn(async move {
        engine
            .execute(
                ApiCommand::UseEntity {
                    guid: corpse_guid,
                    unrestricted: true,
                },
                WaitPolicy {
                    until: WaitUntil::Settled,
                    timeout_ms: Some(2_000),
                },
            )
            .await
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    let _ = event_tx.send(ClientViewEvent::TransientString {
        message: "You do not yet have the right to loot the Corpse of High Acolyte.".into(),
    });
    let _ = event_tx.send(ClientViewEvent::BusyOperationFinished {
        operation: BusyOperationKind::Use,
        result: BusyOperationResult::Completed {
            error: WeenieError::None,
            parameter: None,
        },
    });
    let use_resp = use_task.await.unwrap().unwrap();
    assert!(use_resp.settled);
    let Some(CommandOutcome::Busy(busy)) = use_resp.outcome else {
        panic!("expected Busy outcome, got {:?}", use_resp.outcome);
    };
    assert!(!busy.succeeded);
    assert_eq!(busy.opened_container, Some(false));
    assert_eq!(
        busy.error.as_deref(),
        Some("You do not yet have the right to loot the Corpse of High Acolyte.")
    );

    drop(server);
    let _ = shutdown_tx.send(());
    let _ = task.await;
}

#[tokio::test]
async fn soul_emote_rejected_in_combat_stance_and_accepted_in_peace() {
    let combat_fixture = spawn_synthetic_client_with(|client| {
        let player_guid = client.world_mut().player.guid;
        client
            .world_mut()
            .entities
            .get_mut(player_guid)
            .expect("player entity")
            .properties
            .ints
            .insert(PropertyInt::CombatMode, CombatMode::Magic as i32);
    });
    let combat_engine = LiveApiEngine::start(
        combat_fixture.handle.clone(),
        LiveApiEngineConfig {
            client_kind: "h3d",
            catalogs: None,
            ui: None,
            hud: None,
        },
    );

    let err = combat_engine
        .execute(
            ApiCommand::Chat {
                action: ChatCommandSpec::SoulEmote {
                    token: "wave".into(),
                },
            },
            WaitPolicy::default(),
        )
        .await
        .expect_err("soul-emote should be rejected while in magic combat mode");
    assert_eq!(err.code, ApiErrorCode::InvalidRequest);
    assert!(err.message.contains("peace combat mode"));

    let peace_fixture = spawn_synthetic_client();
    let peace_engine = LiveApiEngine::start(
        peace_fixture.handle.clone(),
        LiveApiEngineConfig {
            client_kind: "h3d",
            catalogs: None,
            ui: None,
            hud: None,
        },
    );
    let ok = peace_engine
        .execute(
            ApiCommand::Chat {
                action: ChatCommandSpec::SoulEmote {
                    token: "wave".into(),
                },
            },
            WaitPolicy::default(),
        )
        .await
        .expect("soul-emote should succeed in peace mode");
    assert!(ok.accepted);
}

#[tokio::test]
async fn spell_inspection_and_content_spells_report_component_readiness() {
    use holtburger_common::properties::{InventoryEntryKind, WorldObjectPropertyAccessorsMut as _};
    use holtburger_content::spells::{ComponentDefinition, SpellComponentCategory};
    use holtburger_core::ClientCommand;
    use holtburger_dat::file_type::spell_table::SpellBase;
    use holtburger_live_api::StaticReferenceCatalogs;
    use holtburger_protocol::messages::{
        GameEvent, GameEventMessage, GameMessage, ViewContentsEventData, ViewContentsEventItem,
    };
    use holtburger_world::spell::{MagicSchool, SpellCatalog};
    use holtburger_world::stats::{Skill, SkillType, TrainingLevel};
    use serde_json::json;

    const WAR_SPELL: u32 = 2001;
    const READY_SPELL: u32 = 2002;
    const SCARAB_COMPONENT: u32 = 1; // Lead Scarab (tier 1 -> 1 prismatic taper under foci)
    const COPPER_COMPONENT: u32 = 3; // Copper Scarab (tier 3 -> 3 prismatic tapers under foci)
    const PRISMATIC_COMPONENT: u32 = 188;
    const LEAD_WCID: u32 = 753;
    const COPPER_WCID: u32 = 755;
    const TAPER_WCID: u32 = 20630;

    let mut spells = SpellCatalog::default();
    for (id, name, scarab) in [
        (WAR_SPELL, "Copper Bolt", COPPER_COMPONENT),
        (READY_SPELL, "Lead Bolt", SCARAB_COMPONENT),
    ] {
        spells.spells.insert(
            id,
            SpellBase {
                name: name.into(),
                school: MagicSchool::WarMagic as u32,
                components: [scarab, 7, 0, 0, 0, 0, 0, 0],
                ..SpellBase::default()
            }
            .into(),
        );
    }
    let spells = Arc::new(spells);
    let fixture = spawn_synthetic_client_with(|client| {
        let player = client.world_mut().player.guid;
        client.seed_synthetic_player(player, "MageBot", WorldPosition::default());
        let world = client.world_mut();
        world.spell_catalog = Arc::clone(&spells);
        world
            .player
            .spells
            .extend([(WAR_SPELL, 1.0), (READY_SPELL, 1.0)]);
        world.player.skills.insert(
            SkillType::WarMagic,
            Skill {
                skill_type: SkillType::WarMagic,
                ranks: 0,
                max_ranks: 0,
                init: 100,
                spent_xp: 0,
                next_rank_xp: None,
                base: 100,
                current: 100,
                training: TrainingLevel::Trained,
                trained_cost: 0,
                specialized_cost: 0,
                breakdown: Default::default(),
            },
        );
        world
            .player_entity_mut()
            .unwrap()
            .set_int_prop(PropertyInt::AugmentationInfusedWarMagic, 1);
        world.player.skills.insert(
            SkillType::WarMagic,
            Skill {
                skill_type: SkillType::WarMagic,
                ranks: 0,
                max_ranks: 0,
                init: 100,
                spent_xp: 0,
                next_rank_xp: None,
                base: 100,
                current: 100,
                training: TrainingLevel::Trained,
                trained_cost: 0,
                specialized_cost: 0,
                breakdown: Default::default(),
            },
        );
        // Carry 1 Lead Scarab, 1 Copper Scarab, and 2 Prismatic Tapers (enough for READY_SPELL=1, short for WAR_SPELL=3).
        let lead = Guid(0x9100_0001);
        let copper = Guid(0x9100_0002);
        let tapers = Guid(0x9100_0003);
        world.handle_message(&GameMessage::GameEvent(Box::new(GameEventMessage {
            target: player,
            sequence: 0,
            event: GameEvent::ViewContents(Box::new(ViewContentsEventData {
                container: player,
                items: vec![
                    ViewContentsEventItem {
                        guid: lead,
                        container_type: InventoryEntryKind::Item,
                    },
                    ViewContentsEventItem {
                        guid: copper,
                        container_type: InventoryEntryKind::Item,
                    },
                    ViewContentsEventItem {
                        guid: tapers,
                        container_type: InventoryEntryKind::Item,
                    },
                ],
            })),
        })));
        for (guid, name, wcid, stack) in [
            (lead, "Lead Scarab", LEAD_WCID, 1),
            (copper, "Copper Scarab", COPPER_WCID, 1),
            (tapers, "Prismatic Taper", TAPER_WCID, 2),
        ] {
            let mut item = Entity::new(guid, name.into(), WorldPosition::default());
            item.wcid = Some(wcid);
            item.set_int_prop(PropertyInt::StackSize, stack);
            world.add_entity(item);
        }
    });
    fixture
        .handle
        .send_user_acknowledged(ClientCommand::RequestCurrentApplicationState)
        .await
        .unwrap();
    let server = start_server(
        fixture.handle.clone(),
        LiveApiServerConfig {
            client_kind: "h3d",
            port: 0,
            catalogs: Some(StaticReferenceCatalogs {
                spells: Arc::clone(&spells),
                skills: Arc::default(),
                terrain: None,
                spell_components: Arc::new(
                    [
                        (
                            SCARAB_COMPONENT,
                            ComponentDefinition {
                                wcid: Some(LEAD_WCID),
                                name: "Lead Scarab".into(),
                                icon: 0,
                                category: Some(SpellComponentCategory::Scarab),
                            },
                        ),
                        (
                            COPPER_COMPONENT,
                            ComponentDefinition {
                                wcid: Some(COPPER_WCID),
                                name: "Copper Scarab".into(),
                                icon: 0,
                                category: Some(SpellComponentCategory::Scarab),
                            },
                        ),
                        (
                            PRISMATIC_COMPONENT,
                            ComponentDefinition {
                                wcid: Some(TAPER_WCID),
                                name: "Prismatic Taper".into(),
                                icon: 0,
                                category: Some(SpellComponentCategory::Taper),
                            },
                        ),
                    ]
                    .into(),
                ),
            }),
            ui: None,
            hud: None,
            discovery_dir: None,
            write_discovery: false,
        },
    )
    .await
    .unwrap();
    let http = reqwest::Client::new();

    // Missing components for WAR_SPELL (needs 3 tapers, only 2 carried).
    let missing_resp: Value = http
        .post(format!("{}/v1/preview", server.base_url()))
        .json(&json!({ "kind": "spell-inspection", "spellId": WAR_SPELL }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(missing_resp["outcome"]["readiness"]["hasComponents"], false);
    assert_eq!(
        missing_resp["outcome"]["readiness"]["missingComponents"],
        json!([{
            "componentId": PRISMATIC_COMPONENT,
            "name": "Prismatic Taper",
            "wcid": TAPER_WCID,
            "required": 3,
            "available": 2
        }])
    );

    // Sufficient components for READY_SPELL (needs 1 scarab + 1 taper).
    let ready_resp: Value = http
        .post(format!("{}/v1/preview", server.base_url()))
        .json(&json!({ "kind": "spell-inspection", "spellId": READY_SPELL }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ready_resp["outcome"]["readiness"]["hasComponents"], true);
    assert!(
        ready_resp["outcome"]["readiness"]
            .get("missingComponents")
            .is_none()
    );

    // GET /v1/content/spells?known=true&hasComponents=true returns only READY_SPELL.
    let castable: Value = http
        .get(format!(
            "{}/v1/content/spells?known=true&hasComponents=true",
            server.base_url()
        ))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let list = castable.as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["id"], READY_SPELL);

    // Enabling componentless casting (PropertyBool::SpellComponentsRequired = false) updates
    // GET /v1/self, satisfies spell-inspection readiness, and includes WAR_SPELL in hasComponents.
    let self_before: Value = http
        .get(format!("{}/v1/self", server.base_url()))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(self_before["spellComponentsRequired"], true);

    let free_fixture = spawn_synthetic_client_with(|client| {
        let player = client.world_mut().player.guid;
        client.seed_synthetic_player(player, "+Jorkle", WorldPosition::default());
        let world = client.world_mut();
        world.spell_catalog = Arc::clone(&spells);
        world
            .player
            .spells
            .extend([(WAR_SPELL, 1.0), (READY_SPELL, 1.0)]);
        world.player.skills.insert(
            SkillType::WarMagic,
            Skill {
                skill_type: SkillType::WarMagic,
                ranks: 0,
                max_ranks: 0,
                init: 100,
                spent_xp: 0,
                next_rank_xp: None,
                base: 100,
                current: 100,
                training: TrainingLevel::Trained,
                trained_cost: 0,
                specialized_cost: 0,
                breakdown: Default::default(),
            },
        );
        world.player_entity_mut().unwrap().properties.bools.insert(
            holtburger_common::properties::PropertyBool::SpellComponentsRequired,
            false,
        );
    });
    free_fixture
        .handle
        .send_user_acknowledged(ClientCommand::RequestCurrentApplicationState)
        .await
        .unwrap();
    let free_server = start_server(
        free_fixture.handle.clone(),
        LiveApiServerConfig {
            client_kind: "h3d",
            port: 0,
            catalogs: Some(StaticReferenceCatalogs {
                spells: Arc::clone(&spells),
                skills: Arc::default(),
                terrain: None,
                spell_components: Arc::default(),
            }),
            ui: None,
            hud: None,
            discovery_dir: None,
            write_discovery: false,
        },
    )
    .await
    .unwrap();

    let self_after: Value = http
        .get(format!("{}/v1/self", free_server.base_url()))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(self_after["spellComponentsRequired"], false);

    let free_preview: Value = http
        .post(format!("{}/v1/preview", free_server.base_url()))
        .json(&json!({ "kind": "spell-inspection", "spellId": WAR_SPELL }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(free_preview["outcome"]["readiness"]["hasComponents"], true);
    assert!(
        free_preview["outcome"]["readiness"]
            .get("missingComponents")
            .is_none()
    );

    let free_castable: Value = http
        .get(format!(
            "{}/v1/content/spells?known=true&hasComponents=true",
            free_server.base_url()
        ))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let free_ids: Vec<u64> = free_castable
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_u64().unwrap())
        .collect();
    assert_eq!(free_ids, vec![u64::from(WAR_SPELL), u64::from(READY_SPELL)]);
}

#[tokio::test]
async fn spatial_path_and_sweep_previews_advertise_macro_terrain_and_validate_inputs() {
    use holtburger_content::{
        LandblockTerrain, StaticTerrainSource, TerrainCellDiagonals, TerrainCollisionSurface,
    };
    use holtburger_live_api::StaticReferenceCatalogs;

    struct FixedTerrainSource(std::collections::HashMap<u32, TerrainCollisionSurface>);
    impl StaticTerrainSource for FixedTerrainSource {
        fn load_terrain_surface(
            &self,
            owner: u32,
        ) -> anyhow::Result<Option<TerrainCollisionSurface>> {
            Ok(self.0.get(&owner).cloned())
        }
    }

    let center_lb = 0xbaea_ffff_u32;
    let flat_surface = TerrainCollisionSurface::from_terrain(&LandblockTerrain {
        grid_size: 9,
        tile_size: 24.0,
        height_indices: vec![0; 81],
        heights: vec![24.5; 81],
        terrain_samples: vec![0; 81],
        cell_diagonals: TerrainCellDiagonals::for_landblock(center_lb),
    })
    .unwrap();
    let mut surfaces = std::collections::HashMap::new();
    surfaces.insert(center_lb, flat_surface);

    let fixture = spawn_synthetic_client_with(|client| {
        let player = client.world_mut().player.guid;
        client.seed_synthetic_player(
            player,
            "OverlandScout",
            WorldPosition::from_outdoor_frame(
                Guid(center_lb),
                Vector3::new(96.0, 96.0, 24.5),
                Default::default(),
            ),
        );
    });

    // Without a terrain provider mounted, `content.macro-terrain` capability is absent.
    let no_terrain_engine = engine_default(&fixture.handle);
    assert!(
        !no_terrain_engine
            .capabilities()
            .iter()
            .any(|cap| cap == "content.macro-terrain")
    );

    // With a terrain provider mounted, capability is advertised for macro receding-horizon routing.
    let server = start_server(
        fixture.handle.clone(),
        LiveApiServerConfig {
            client_kind: "h3d",
            port: 0,
            catalogs: Some(StaticReferenceCatalogs {
                spells: Arc::default(),
                skills: Arc::default(),
                spell_components: Arc::default(),
                terrain: Some(Arc::new(FixedTerrainSource(surfaces))),
            }),
            ui: None,
            hud: None,
            discovery_dir: None,
            write_discovery: false,
        },
    )
    .await
    .unwrap();
    assert!(
        server
            .engine()
            .capabilities()
            .iter()
            .any(|cap| cap == "content.macro-terrain")
    );

    let http = reqwest::Client::new();
    let preview_url = format!("{}/v1/preview", server.base_url());

    // Unified `path` rejects null target, invalid arrivalRadius, invalid maxDropHeight, invalid
    // avoid radius, and non-indoor corridor/avoid cell filters.
    for payload in [
        json!({
            "kind": "path",
            "to": {
                "landblockId": 0u32,
                "coords": { "x": 10.0, "y": 10.0, "z": 0.0 },
                "rotation": { "w": 1.0, "x": 0.0, "y": 0.0, "z": 0.0 }
            }
        }),
        json!({
            "kind": "path",
            "to": {
                "landblockId": 0x0101_0001u32,
                "coords": { "x": 20.0, "y": 20.0, "z": 0.0 },
                "rotation": { "w": 1.0, "x": 0.0, "y": 0.0, "z": 0.0 }
            },
            "maxDropHeight": 50.0
        }),
        json!({
            "kind": "sphere-sweep",
            "to": {
                "landblockId": 0x0101_0001u32,
                "coords": { "x": 10.0, "y": 10.0, "z": 0.0 },
                "rotation": { "w": 1.0, "x": 0.0, "y": 0.0, "z": 0.0 }
            },
            "heightOffset": 25.0
        }),
        json!({
            "kind": "path",
            "from": {
                "landblockId": 0x0116_0100u32,
                "coords": { "x": 10.0, "y": 10.0, "z": 0.0 },
                "rotation": { "w": 1.0, "x": 0.0, "y": 0.0, "z": 0.0 }
            },
            "to": {
                "landblockId": 0x0116_0101u32,
                "coords": { "x": 20.0, "y": 10.0, "z": 0.0 },
                "rotation": { "w": 1.0, "x": 0.0, "y": 0.0, "z": 0.0 }
            },
            "corridorCellIds": [0x0116_ffffu32]
        }),
    ] {
        let resp = http.post(&preview_url).json(&payload).send().await.unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "payload={payload}");
    }

    let bad_avoid = server
        .engine()
        .preview(ApiPreviewRequest::Path {
            from: None,
            to: WorldPosition::from_outdoor_frame(
                Guid(center_lb),
                Vector3::new(120.0, 96.0, 24.5),
                Default::default(),
            ),
            corridor_cell_ids: None,
            avoid_cell_ids: None,
            avoid_positions: Some(vec![holtburger_live_api::PathAvoidZoneSpec {
                position: WorldPosition::from_outdoor_frame(
                    Guid(center_lb),
                    Vector3::new(108.0, 96.0, 24.5),
                    Default::default(),
                ),
                radius: Some(0.1),
            }]),
            max_drop_height: None,
            arrival_radius: None,
            allow_window_reach: false,
            min_slope_normal_z: None,
            include_dynamic_doors: true,
            avoid_portals: true,
        })
        .await
        .unwrap_err();
    assert_eq!(bad_avoid.code, ApiErrorCode::InvalidRequest);

    for payload in [
        json!({
            "kind": "path",
            "to": {
                "landblockId": 0x0101_ffffu32,
                "coords": { "x": 20.0, "y": 20.0, "z": 0.0 },
                "rotation": { "w": 1.0, "x": 0.0, "y": 0.0, "z": 0.0 }
            },
            "arrivalRadius": -0.5
        }),
        json!({
            "kind": "path",
            "to": {
                "landblockId": 0x0101_ffffu32,
                "coords": { "x": 20.0, "y": 20.0, "z": 0.0 },
                "rotation": { "w": 1.0, "x": 0.0, "y": 0.0, "z": 0.0 }
            },
            "arrivalRadius": 32.0
        }),
        json!({
            "kind": "walkable-surfaces",
            "radius": 0.2
        }),
        json!({
            "kind": "walkable-surfaces",
            "limit": 0
        }),
        json!({
            "kind": "walkable-surfaces",
            "minZOffset": 10.0,
            "maxZOffset": 5.0
        }),
        json!({
            "kind": "walkable-surfaces",
            "cellIds": []
        }),
        json!({
            "kind": "walkable-surfaces",
            "cellIds": [0x0116_ffffu32]
        }),
        json!({
            "kind": "walkable-surfaces",
            "cellIds": [0x0116_0101u32, 0x0117_0101u32]
        }),
    ] {
        let resp = http.post(&preview_url).json(&payload).send().await.unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "payload={payload}");
    }

    // Valid unified `path` requests (outdoor, indoor, and cross-domain outdoor->indoor) pass
    // validation and reach 501 `world.spatial` without a scene.
    for payload in [
        json!({
            "kind": "path",
            "to": {
                "landblockId": 0x0101_ffffu32,
                "coords": { "x": 20.0, "y": 20.0, "z": 0.0 },
                "rotation": { "w": 1.0, "x": 0.0, "y": 0.0, "z": 0.0 }
            },
            "arrivalRadius": 2.5,
            "avoidPortals": false,
            "avoidPositions": [
                {
                    "position": {
                        "landblockId": 0x0101_0001u32,
                        "coords": { "x": 10.0, "y": 10.0, "z": 0.0 },
                        "rotation": { "w": 1.0, "x": 0.0, "y": 0.0, "z": 0.0 }
                    },
                    "radius": 6.0
                }
            ]
        }),
        json!({
            "kind": "path",
            "from": {
                "landblockId": 0x0116_0001u32,
                "coords": { "x": 10.0, "y": 10.0, "z": 0.0 },
                "rotation": { "w": 1.0, "x": 0.0, "y": 0.0, "z": 0.0 }
            },
            "to": {
                "landblockId": 0x0116_0101u32,
                "coords": { "x": 20.0, "y": 10.0, "z": 0.0 },
                "rotation": { "w": 1.0, "x": 0.0, "y": 0.0, "z": 0.0 }
            },
            "arrivalRadius": 2.5,
            "allowWindowReach": true
        }),
        json!({
            "kind": "walkable-surfaces",
            "center": {
                "landblockId": 0x5860_0274u32,
                "coords": { "x": 40.0, "y": -70.0, "z": 15.0 },
                "rotation": { "w": 1.0, "x": 0.0, "y": 0.0, "z": 0.0 }
            },
            "cellIds": [0x5860_0274u32],
            "minZOffset": 0.5,
            "maxZOffset": 20.0,
            "checkJumpReachable": true,
            "from": {
                "landblockId": 0x5860_0214u32,
                "coords": { "x": 36.5, "y": -64.0, "z": 7.85 },
                "rotation": { "w": 1.0, "x": 0.0, "y": 0.0, "z": 0.0 }
            }
        }),
        json!({
            "kind": "jump-to",
            "from": {
                "landblockId": 0x5860_0214u32,
                "coords": { "x": 36.5, "y": -64.0, "z": 7.85 },
                "rotation": { "w": 1.0, "x": 0.0, "y": 0.0, "z": 0.0 }
            },
            "target": {
                "landblockId": 0x5860_024du32,
                "coords": { "x": 36.5, "y": -66.0, "z": 15.47 },
                "rotation": { "w": 1.0, "x": 0.0, "y": 0.0, "z": 0.0 }
            }
        }),
    ] {
        let resp = http.post(&preview_url).json(&payload).send().await.unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::NOT_IMPLEMENTED,
            "payload={payload}"
        );
    }
}

#[tokio::test]
async fn recall_command_settles_on_portal_roundtrip_and_on_error_notice() {
    use holtburger_core::client::recall::RecallDestination;
    use holtburger_core::client::types::{ClientLifecycleState, ClientWorldActivationCause};
    use holtburger_live_api::LifecyclePhase;
    use holtburger_protocol::errors::WeenieError;

    let fixture = spawn_synthetic_client();
    let engine = engine_default(&fixture.handle);

    // 1. Recall succeeds after PortalSpace -> InWorld lifecycle roundtrip.
    let event_tx = fixture.event_tx.clone();
    let emit_task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        let _ = event_tx.send(ClientViewEvent::LifecycleChanged(
            ClientLifecycleState::PortalSpace {
                world_generation: 2,
                cause: ClientWorldActivationCause::Teleport,
            },
        ));
        tokio::time::sleep(Duration::from_millis(20)).await;
        let _ = event_tx.send(ClientViewEvent::LifecycleChanged(
            ClientLifecycleState::InWorld,
        ));
    });
    let arrived = engine
        .execute(
            ApiCommand::Recall {
                destination: RecallDestination::Lifestone,
            },
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(2_000),
            },
        )
        .await
        .unwrap();
    emit_task.await.unwrap();
    assert!(arrived.accepted);
    assert!(arrived.settled);
    assert!(!arrived.timed_out);
    assert_eq!(
        arrived.outcome,
        Some(holtburger_live_api::types::CommandOutcome::Lifecycle(
            holtburger_live_api::types::LifecycleOutcome {
                lifecycle: LifecyclePhase::InWorld,
                rejection: None,
            }
        ))
    );

    // While the synthetic client has not received a real TeleportStarted packet, `/v1/self.busy`
    // surfaces `Recall` and concurrent recalls are rejected with `Busy`.
    let self_view = engine.self_state().await.unwrap();
    assert_eq!(
        self_view.busy,
        Some(holtburger_core::BusyOperationKind::Recall)
    );

    // 2. Unrelated portal/wire errors must not prematurely settle an active recall; genuine
    //    recall rejection settles via `BusyOperationFinished { Recall, Completed { error } }`.
    let fixture2 = spawn_synthetic_client();
    let engine2 = engine_default(&fixture2.handle);
    let event_tx = fixture2.event_tx.clone();
    let err_task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(25)).await;
        let _ = event_tx.send(ClientViewEvent::WeenieError {
            error: WeenieError::YouMustCompleteQuestToUsePortal,
            parameter: None,
        });
        tokio::time::sleep(Duration::from_millis(35)).await;
        let _ = event_tx.send(ClientViewEvent::BusyOperationFinished {
            operation: holtburger_core::BusyOperationKind::Recall,
            result: holtburger_core::BusyOperationResult::Completed {
                error: WeenieError::YouHaveMovedTooFar,
                parameter: None,
            },
        });
    });
    let interrupted = engine2
        .execute(
            ApiCommand::Recall {
                destination: RecallDestination::Marketplace,
            },
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(2_000),
            },
        )
        .await
        .unwrap();
    err_task.await.unwrap();
    assert!(interrupted.accepted);
    assert!(interrupted.settled);
    assert!(!interrupted.timed_out);
    match interrupted.outcome {
        Some(holtburger_live_api::types::CommandOutcome::Lifecycle(outcome)) => {
            assert_eq!(outcome.lifecycle, LifecyclePhase::InWorld);
            assert!(
                outcome
                    .rejection
                    .as_deref()
                    .is_some_and(|r| r.to_ascii_lowercase().contains("moved too far")),
                "expected recall-specific rejection, got {:?}",
                outcome.rejection
            );
        }
        other => panic!("expected Lifecycle rejection outcome, got {other:?}"),
    }

    // 3. Silent server drop fails fast via `BusyOperationFinished { Recall, Failed }`.
    let fixture3 = spawn_synthetic_client();
    let engine3 = engine_default(&fixture3.handle);
    let event_tx = fixture3.event_tx.clone();
    let drop_task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        let _ = event_tx.send(ClientViewEvent::BusyOperationFinished {
            operation: holtburger_core::BusyOperationKind::Recall,
            result: holtburger_core::BusyOperationResult::Failed {
                message: "recall did not start (server busy or rejected)".into(),
            },
        });
    });
    let dropped = engine3
        .execute(
            ApiCommand::Recall {
                destination: RecallDestination::Lifestone,
            },
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(2_000),
            },
        )
        .await
        .unwrap();
    drop_task.await.unwrap();
    assert!(dropped.accepted && dropped.settled && !dropped.timed_out);
    match dropped.outcome {
        Some(holtburger_live_api::types::CommandOutcome::Lifecycle(outcome)) => {
            assert_eq!(outcome.lifecycle, LifecyclePhase::InWorld);
            assert!(
                outcome
                    .rejection
                    .as_deref()
                    .is_some_and(|r| r.contains("recall did not start"))
            );
        }
        other => panic!("expected fast-fail Lifecycle rejection outcome, got {other:?}"),
    }
}

#[tokio::test]
async fn entities_and_combat_expose_active_aggro_without_including_idle_hostiles() {
    let active_golem = Guid(0x8800_0001);
    let idle_golem = Guid(0x8800_0002);
    let fixture = spawn_synthetic_client_with(|client| {
        let player = client.world_mut().player.guid;
        client.seed_synthetic_player(
            player,
            "DefenderBot",
            world_pos(0x0101_0001, 10.0, 10.0, 0.0),
        );
        let world = client.world_mut();
        for (guid, x) in [(active_golem, 13.0), (idle_golem, 28.0)] {
            let mut mob = Entity::new(
                guid,
                "Magma Golem".into(),
                world_pos(0x0101_0001, x, 10.0, 0.0),
            );
            mob.flags = ObjectDescriptionFlag::ATTACKABLE;
            mob.set_int_prop(PropertyInt::ItemType, ItemType::CREATURE.bits() as i32);
            world.add_entity(mob);
        }
        // Only active_golem targets the player; idle_golem stays untouched in an adjacent room.
        world.admit_entity_sticky_target(active_golem, Some(player));
        world.record_player_attacker(active_golem, std::time::Instant::now());
    });

    let engine = engine_default(&fixture.handle);

    let entities = engine
        .entities(holtburger_live_api::EntityFilter::default())
        .await
        .unwrap();
    let active = entities.iter().find(|e| e.guid == active_golem).unwrap();
    let idle = entities.iter().find(|e| e.guid == idle_golem).unwrap();
    assert!(active.is_hostile && active.is_targeting_self);
    assert!(idle.is_hostile && !idle.is_targeting_self);

    let combat = engine.combat().await.unwrap();
    assert_eq!(combat.recent_attackers, vec![active_golem]);
}

#[tokio::test]
async fn vendor_use_drains_vendor_updated_and_locked_doors_report_facts() {
    use holtburger_common::properties::{
        ObjectDescriptionFlag, PropertyBool, PropertyInt, WorldObjectPropertyAccessorsMut as _,
    };
    use holtburger_core::client::types::{BusyOperationKind, BusyOperationResult};
    use holtburger_protocol::errors::WeenieError;
    use holtburger_world::vendor::VendorState;

    let vendor_guid = Guid(0x8900_0001);
    let appraised_door = Guid(0x8900_0002);
    let sounded_door = Guid(0x8900_0003);
    let fixture = spawn_synthetic_client_with(|client| {
        let player = client.world_mut().player.guid;
        let origin = WorldPosition {
            landblock_id: Guid(0x0101_0001),
            coords: holtburger_common::Vector3::new(10.0, 10.0, 0.0),
            rotation: holtburger_common::Quaternion::identity(),
        };
        client.seed_synthetic_player(player, "ShopperBot", origin);
        let world = client.world_mut();

        let mut vendor = Entity::new(vendor_guid, "Archmage".into(), origin);
        // Retail/ACE vendors carry stock in container slots (OPENABLE + ItemsCapacity); keep
        // this fixture faithful so vendor settlement cannot regress into a world-container check.
        vendor.flags = ObjectDescriptionFlag::VENDOR | ObjectDescriptionFlag::OPENABLE;
        vendor.set_int_prop(PropertyInt::ItemsCapacity, 102);
        world.add_entity(vendor);

        let mut door1 = Entity::new(appraised_door, "Iron Door".into(), origin);
        door1.flags = ObjectDescriptionFlag::DOOR;
        door1.set_bool_prop(PropertyBool::Locked, true);
        door1.set_int_prop(PropertyInt::ResistLockpick, 275);
        world.add_entity(door1);

        let mut door2 = Entity::new(sounded_door, "Sylsfear Door".into(), origin);
        door2.flags = ObjectDescriptionFlag::DOOR;
        world.add_entity(door2);
        world.mark_entity_observed_locked(sounded_door);
    });

    let engine = LiveApiEngine::start(
        fixture.handle.clone(),
        LiveApiEngineConfig {
            client_kind: "h3d",
            catalogs: None,
            ui: None,
            hud: None,
        },
    );

    // 1. Locked doors expose `isLocked` (from appraisal OR observed lock sound) and `lockDifficulty`.
    let entities = engine
        .entities(holtburger_live_api::EntityFilter {
            include_facts: true,
            ..Default::default()
        })
        .await
        .unwrap();
    let d1 = entities
        .iter()
        .find(|e| e.guid == appraised_door)
        .unwrap()
        .facts
        .as_ref()
        .unwrap();
    assert_eq!(d1.is_locked, Some(true));
    assert_eq!(d1.lock_difficulty, Some(275));

    let d2 = entities
        .iter()
        .find(|e| e.guid == sounded_door)
        .unwrap()
        .facts
        .as_ref()
        .unwrap();
    assert_eq!(d2.is_locked, Some(true));
    assert_eq!(d2.lock_difficulty, None);

    // 2. `use-entity` on a vendor waits for trailing `VendorUpdated` after `BusyOperationFinished`.
    let event_tx = fixture.event_tx.clone();
    let emit_task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        let _ = event_tx.send(ClientViewEvent::BusyOperationFinished {
            operation: BusyOperationKind::Use,
            result: BusyOperationResult::Completed {
                error: WeenieError::None,
                parameter: None,
            },
        });
        tokio::time::sleep(Duration::from_millis(60)).await;
        let _ = event_tx.send(ClientViewEvent::VendorStateUpdated {
            vendor: Some(VendorState {
                vendor_guid,
                items: Vec::new(),
                buy_multiplier: 1.0,
                sell_multiplier: 1.0,
                merchandise_item_types: 0,
                value_limits: Default::default(),
                alternate_currency_wcid: 0,
                alternate_currency_amount: 0,
                alternate_currency_name: String::new(),
            }),
        });
    });
    let started = std::time::Instant::now();
    let resp = engine
        .execute(
            ApiCommand::UseEntity {
                guid: vendor_guid,
                unrestricted: true,
            },
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(2_000),
            },
        )
        .await
        .unwrap();
    emit_task.await.unwrap();
    assert!(resp.settled);
    assert!(
        started.elapsed() >= Duration::from_millis(80),
        "expected vendor drain to wait for trailing VendorUpdated, elapsed {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn entities_world_only_filters_carried_wielded_and_missiles_before_limit() {
    use holtburger_world::resolve_effective_entity_physics_state;

    let monster_near = Guid(0x8810_0001);
    let monster_far = Guid(0x8810_0002);
    let wielded_sword = Guid(0x8810_0003);
    let carried_gem = Guid(0x8810_0004);
    let frost_bolt = Guid(0x8810_0005);
    let attached_yaoji = Guid(0x8810_0006);

    let fixture = spawn_synthetic_client_with(|client| {
        let player = client.world_mut().player.guid;
        client.seed_synthetic_player(player, "Scanner", world_pos(0x0101_0001, 10.0, 10.0, 0.0));
        let world = client.world_mut();

        for (guid, name, x) in [
            (monster_near, "Near Cultist", 14.0),
            (monster_far, "Far Apprentice", 22.0),
        ] {
            let mut mob = Entity::new(guid, name.into(), world_pos(0x0101_0001, x, 10.0, 0.0));
            mob.flags = ObjectDescriptionFlag::ATTACKABLE;
            mob.set_int_prop(PropertyInt::ItemType, ItemType::CREATURE.bits() as i32);
            world.add_entity(mob);
        }

        // Monster-held weapon spawned as a physics child attachment without public Wielder IID.
        let mut yaoji = Entity::new(
            attached_yaoji,
            "Yaoji".into(),
            world_pos(0x0101_0001, 11.2, 10.0, 0.0),
        );
        yaoji.set_int_prop(PropertyInt::ItemType, ItemType::MELEE_WEAPON.bits() as i32);
        yaoji.set_attachment(Some(holtburger_world::PhysicsAttachment {
            parent: monster_near,
            location: holtburger_common::ParentLocation::RightHand,
            placement: holtburger_common::Placement::Resting,
        }));
        world.add_entity(yaoji);

        let mut sword = Entity::new(wielded_sword, "Tachi".into(), WorldPosition::default());
        sword.set_int_prop(PropertyInt::ItemType, ItemType::MELEE_WEAPON.bits() as i32);
        world.add_entity(sword);
        set_entity_iid_prop(
            world,
            1,
            wielded_sword,
            PropertyInstanceId::Wielder,
            monster_near,
        );

        world.add_entity(Entity::new(
            carried_gem,
            "Pyreal".into(),
            WorldPosition::default(),
        ));
        set_entity_iid_prop(world, 2, carried_gem, PropertyInstanceId::Container, player);

        let mut bolt = Entity::new(
            frost_bolt,
            "Frost Bolt".into(),
            world_pos(0x0101_0001, 11.0, 10.0, 1.0),
        );
        bolt.physics
            .reconcile(resolve_effective_entity_physics_state(
                PhysicsState::MISSILE,
            ));
        world.add_entity(bolt);
    });

    let engine = engine_default(&fixture.handle);

    // Without `worldOnly` and without a limit, carried/wielded/attached gear and projectiles are all listed.
    let all_guids: Vec<Guid> = engine
        .entities(EntityFilter::default())
        .await
        .unwrap()
        .into_iter()
        .map(|e| e.guid)
        .collect();
    for guid in [wielded_sword, carried_gem, frost_bolt, attached_yaoji] {
        assert!(all_guids.contains(&guid));
    }

    // Without `worldOnly`, Frost Bolt and attached Yaoji consume slots under `limit=4`, truncating Far Apprentice.
    let unfiltered_guids: Vec<Guid> = engine
        .entities(EntityFilter {
            limit: Some(4),
            ..Default::default()
        })
        .await
        .unwrap()
        .into_iter()
        .map(|e| e.guid)
        .collect();
    assert!(unfiltered_guids.contains(&frost_bolt));
    assert!(unfiltered_guids.contains(&attached_yaoji));
    assert!(!unfiltered_guids.contains(&monster_far));

    // With `worldOnly=true` and `limit=3`, non-world entities are excluded before truncation.
    let world_guids: Vec<Guid> = engine
        .entities(EntityFilter {
            world_only: true,
            limit: Some(3),
            ..Default::default()
        })
        .await
        .unwrap()
        .into_iter()
        .map(|e| e.guid)
        .collect();
    assert!(world_guids.contains(&monster_near));
    assert!(world_guids.contains(&monster_far));
    for excluded in [wielded_sword, carried_gem, frost_bolt, attached_yaoji] {
        assert!(!world_guids.contains(&excluded));
    }
}

#[tokio::test]
async fn entity_summary_and_inventory_surface_is_rare() {
    use holtburger_world::RARE_ICON_UNDERLAY_DID;

    let ground_rare = Guid(0x8820_0001);
    let carried_rare = Guid(0x8820_0002);
    let carried_plain = Guid(0x8820_0003);

    let fixture = spawn_synthetic_client_with(|client| {
        let player = client.world_mut().player.guid;
        let origin = world_pos(0x0101_0001, 10.0, 10.0, 0.0);
        client.seed_synthetic_player(player, "Looter", origin);
        let world = client.world_mut();

        let mut drop_item = Entity::new(ground_rare, "Rare Armor".into(), origin);
        drop_item.set_did_prop(PropertyDataId::IconUnderlay, RARE_ICON_UNDERLAY_DID);
        world.add_entity(drop_item);

        let mut gem = Entity::new(carried_rare, "Rare Gem".into(), WorldPosition::default());
        gem.set_int_prop(PropertyInt::RareId, 17);
        world.add_entity(gem);
        set_entity_iid_prop(
            world,
            1,
            carried_rare,
            PropertyInstanceId::Container,
            player,
        );

        world.add_entity(Entity::new(
            carried_plain,
            "Pyreal".into(),
            WorldPosition::default(),
        ));
        set_entity_iid_prop(
            world,
            2,
            carried_plain,
            PropertyInstanceId::Container,
            player,
        );
    });

    let engine = engine_default(&fixture.handle);

    let entities = engine.entities(EntityFilter::default()).await.unwrap();
    assert!(
        entities
            .iter()
            .find(|e| e.guid == ground_rare)
            .unwrap()
            .is_rare
    );
    assert!(
        entities
            .iter()
            .find(|e| e.guid == carried_rare)
            .unwrap()
            .is_rare
    );
    assert!(
        !entities
            .iter()
            .find(|e| e.guid == carried_plain)
            .unwrap()
            .is_rare
    );

    let inventory = engine.inventory().await.unwrap();
    let items: Vec<_> = inventory.containers.iter().flat_map(|c| &c.items).collect();
    assert!(
        items
            .iter()
            .find(|i| i.guid == carried_rare)
            .unwrap()
            .is_rare
    );
    assert!(
        !items
            .iter()
            .find(|i| i.guid == carried_plain)
            .unwrap()
            .is_rare
    );
}

#[tokio::test]
async fn hud_bars_enriches_names_and_slots_and_rejects_without_hud_hook() {
    use holtburger_dat::file_type::spell_table::SpellBase;
    use holtburger_world::spell::SpellCatalog;

    let wand_guid = Guid(0x8830_0001);
    let stone_guid = Guid(0x8830_0002);

    let mut spells = SpellCatalog::default();
    spells.spells.insert(
        2088,
        SpellBase {
            name: "Incantation of Flame Bolt".into(),
            ..SpellBase::default()
        }
        .into(),
    );
    let spells = Arc::new(spells);

    let fixture = spawn_synthetic_client_with(|client| {
        let player = client.world_mut().player.guid;
        client.seed_synthetic_player(player, "Mage", world_pos(0x0101_0001, 10.0, 10.0, 0.0));
        let world = client.world_mut();
        world.spell_catalog = Arc::clone(&spells);
        world.add_entity(Entity::new(
            wand_guid,
            "Fire Wand".into(),
            WorldPosition::default(),
        ));
        world.add_entity(Entity::new(
            stone_guid,
            "Major Mana Stone".into(),
            WorldPosition::default(),
        ));
    });

    // Without h3d.hud hook (TUI), `hud_bars()` fails cleanly with UnsupportedCapability.
    let tui_engine = LiveApiEngine::start(
        fixture.handle.clone(),
        LiveApiEngineConfig {
            client_kind: "tui",
            catalogs: None,
            ui: None,
            hud: None,
        },
    );
    assert_eq!(
        tui_engine.hud_bars().await.unwrap_err().code,
        ApiErrorCode::UnsupportedCapability
    );

    // With h3d.hud hook, live entity names, decoded EquipMask slot names, and spell names enrich.
    let hud = Arc::new(TestHudHook::default());
    *hud.bars.lock().unwrap() = HudBarsView {
        action_bars: vec![HudActionBar {
            id: 1,
            index: 0,
            cells: vec![
                HudActionBarCell {
                    slot: 0,
                    content: HudActionBarCellContent::Item {
                        mode: HudItemActionMode::Targeted,
                        item_guid: stone_guid,
                        name: None,
                    },
                },
                HudActionBarCell {
                    slot: 2,
                    content: HudActionBarCellContent::Loadout {
                        name: "Fire Suit".into(),
                        bindings: vec![
                            HudLoadoutBinding {
                                item: Some(wand_guid),
                                equip_mask: EquipMask::CASTER.bits(),
                                slots: Vec::new(),
                                name: None,
                            },
                            HudLoadoutBinding {
                                item: None,
                                equip_mask: EquipMask::SHIELD.bits(),
                                slots: Vec::new(),
                                name: None,
                            },
                        ],
                    },
                },
                HudActionBarCell {
                    slot: 4,
                    content: HudActionBarCellContent::ChatMacro {
                        name: "Buffs".into(),
                        lines: vec!["@t BuffBot, buff".into()],
                    },
                },
            ],
        }],
        spell_bar: HudSpellBar {
            selected_tab: 1,
            tabs: vec![HudSpellBarTab {
                tab: 1,
                slots: vec![HudSpellBarSlot {
                    slot: 0,
                    spell_id: 2088,
                    name: None,
                }],
            }],
        },
    };

    let h3d_engine = engine_with_hud(&fixture.handle, hud);

    let bars = h3d_engine.hud_bars().await.unwrap();
    assert_eq!(bars.action_bars.len(), 1);
    assert_eq!(bars.action_bars[0].cells.len(), 3);
    match &bars.action_bars[0].cells[0].content {
        HudActionBarCellContent::Item {
            mode,
            item_guid,
            name,
        } => {
            assert_eq!(*mode, HudItemActionMode::Targeted);
            assert_eq!(*item_guid, stone_guid);
            assert_eq!(name.as_deref(), Some("Major Mana Stone"));
        }
        other => panic!("expected item cell, got {other:?}"),
    }
    match &bars.action_bars[0].cells[1].content {
        HudActionBarCellContent::Loadout { name, bindings } => {
            assert_eq!(name, "Fire Suit");
            assert_eq!(bindings[0].item, Some(wand_guid));
            assert_eq!(bindings[0].name.as_deref(), Some("Fire Wand"));
            assert_eq!(bindings[0].slots, vec!["caster"]);
            assert_eq!(bindings[1].item, None);
            assert_eq!(bindings[1].slots, vec!["shield"]);
        }
        other => panic!("expected loadout cell, got {other:?}"),
    }
    assert_eq!(bars.spell_bar.selected_tab, 1);
    assert_eq!(
        bars.spell_bar.tabs[0].slots[0].name.as_deref(),
        Some("Incantation of Flame Bolt")
    );

    // WS `ApiQuery::HudBars` returns the exact same enriched JSON shape.
    let ws_value = h3d_engine.query(ApiQuery::HudBars).await.unwrap();
    let round_tripped: HudBarsView = serde_json::from_value(ws_value).unwrap();
    assert_eq!(round_tripped, bars);
}

#[tokio::test]
async fn apply_equipment_set_validates_fast_paths_already_equipped_and_settles() {
    let wand_guid = Guid(0x8840_0001);
    let missing_guid = Guid(0x8840_9999);

    let fixture = spawn_synthetic_client_with(|client| {
        let player = client.world_mut().player.guid;
        client.seed_synthetic_player(player, "Equipper", world_pos(0x0101_0001, 10.0, 10.0, 0.0));
        let world = client.world_mut();

        world.add_entity(Entity::new(
            wand_guid,
            "Fire Wand".into(),
            WorldPosition::default(),
        ));
        set_entity_iid_prop(world, 1, wand_guid, PropertyInstanceId::Wielder, player);
        set_entity_int_prop_msg(
            world,
            2,
            wand_guid,
            PropertyInt::CurrentWieldedLocation,
            EquipMask::CASTER.bits() as i32,
        );
    });

    let engine = engine_default(&fixture.handle);
    let settled = WaitPolicy {
        until: WaitUntil::Settled,
        timeout_ms: Some(1_000),
    };

    // 1. Empty bindings and zero equipMask fail validation immediately.
    assert_eq!(
        engine
            .execute(
                ApiCommand::ApplyEquipmentSet {
                    bindings: Vec::new()
                },
                settled
            )
            .await
            .unwrap_err()
            .code,
        ApiErrorCode::InvalidRequest
    );
    assert_eq!(
        engine
            .execute(
                ApiCommand::ApplyEquipmentSet {
                    bindings: vec![EquipmentBindingSpec {
                        item: Some(wand_guid),
                        equip_mask: 0,
                    }],
                },
                settled,
            )
            .await
            .unwrap_err()
            .code,
        ApiErrorCode::InvalidRequest
    );

    // 2. When every binding (equipped wand + empty shield slot) is already satisfied, settle immediately.
    let already = engine
        .execute(
            ApiCommand::ApplyEquipmentSet {
                bindings: vec![
                    EquipmentBindingSpec {
                        item: Some(wand_guid),
                        equip_mask: EquipMask::CASTER.bits(),
                    },
                    EquipmentBindingSpec {
                        item: None,
                        equip_mask: EquipMask::SHIELD.bits(),
                    },
                ],
            },
            settled,
        )
        .await
        .unwrap();
    assert!(already.settled && !already.timed_out);
    match already.outcome {
        Some(CommandOutcome::EquipmentSet(eq)) => {
            assert_eq!(eq.settled_by, "already-equipped");
            assert_eq!(eq.satisfied, 2);
            assert_eq!(eq.total, 2);
            assert!(eq.error.is_none());
        }
        other => panic!("expected already-equipped EquipmentSet outcome, got {other:?}"),
    }

    // 3. Requesting an unavailable item settles cleanly as rejected via client equipment-set feedback.
    let rejected = engine
        .execute(
            ApiCommand::ApplyEquipmentSet {
                bindings: vec![EquipmentBindingSpec {
                    item: Some(missing_guid),
                    equip_mask: EquipMask::CASTER.bits(),
                }],
            },
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(2_000),
            },
        )
        .await
        .unwrap();
    assert!(rejected.settled);
    match rejected.outcome {
        Some(CommandOutcome::EquipmentSet(eq)) => {
            assert_eq!(eq.settled_by, "rejected");
            assert_eq!(eq.satisfied, 0);
            assert_eq!(eq.total, 1);
            assert!(eq.error.is_some());
        }
        other => panic!("expected rejected EquipmentSet outcome, got {other:?}"),
    }
}

#[tokio::test]
async fn cast_spell_hydrates_ui_selection_rejects_unknown_fields_and_fails_fast() {
    use holtburger_common::Quaternion;
    use holtburger_core::ClientCommand;
    use holtburger_dat::file_type::spell_table::SpellBase;
    use holtburger_world::spell::{MagicSchool, SpellCatalog};

    const WEAKEN_LOCK_SPELL: u32 = 4420;
    let door_guid = Guid(0x7009_0010);

    let mut spells = SpellCatalog::default();
    spells.spells.insert(
        WEAKEN_LOCK_SPELL,
        SpellBase {
            name: "Incantation of Weaken Lock".into(),
            school: MagicSchool::ItemEnchantment as u32,
            // Targeted item-enchantment formula (slot 4 talisman 0x31 -> SelectedTarget).
            components: [1, 2, 3, 4, 0x31, 0, 0, 0],
            ..SpellBase::default()
        }
        .into(),
    );
    let spells = Arc::new(spells);

    let fixture = spawn_synthetic_client_with(move |client| {
        let pos = WorldPosition {
            landblock_id: Guid(0x00A4_038B),
            coords: Vector3::new(10.0, 10.0, 0.0),
            rotation: Quaternion::identity(),
        };
        let mut door = Entity::new(door_guid, "Lab Door".into(), pos);
        door.set_int_prop(PropertyInt::ItemType, ItemType::MISC.bits() as i32);
        door.flags = ObjectDescriptionFlag::OPENABLE;
        let world = client.world_mut();
        world.entities.insert(door);
        world
            .player_entity_mut()
            .expect("synthetic player entity")
            .set_int_prop(PropertyInt::CombatMode, CombatMode::Magic as i32);
        world.spell_catalog = Arc::clone(&spells);
        world.player.spells.insert(WEAKEN_LOCK_SPELL, 1.0);
    });
    fixture
        .handle
        .send_user_acknowledged(ClientCommand::RequestCurrentApplicationState)
        .await
        .unwrap();

    let ui = Arc::new(TestUiHook::default());
    let server = start_server(
        fixture.handle.clone(),
        LiveApiServerConfig {
            client_kind: "h3d",
            port: 0,
            catalogs: None,
            ui: Some(ui.clone()),
            hud: None,
            discovery_dir: None,
            write_discovery: false,
        },
    )
    .await
    .unwrap();
    let http = reqwest::Client::new();
    let base = server.base_url();

    // 1. Unknown top-level `"target"` field on cast-spell is rejected loudly (HTTP 400)
    // instead of being silently discarded.
    let bad_field_resp = http
        .post(format!("{base}/v1/command"))
        .json(&json!({
            "command": {
                "kind": "cast-spell",
                "spellId": WEAKEN_LOCK_SPELL,
                "target": door_guid.0,
                "aim": { "kind": "normal" }
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_field_resp.status(), StatusCode::BAD_REQUEST);

    // 2. Targeted spell with neither aim.selection nor active UI selection fails fast (HTTP 400)
    // instead of hanging until the settlement timeout.
    let no_target_resp = http
        .post(format!("{base}/v1/command"))
        .json(&json!({
            "command": {
                "kind": "cast-spell",
                "spellId": WEAKEN_LOCK_SPELL,
                "aim": { "kind": "normal" }
            },
            "wait": { "until": "settled", "timeoutMs": 5000 }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(no_target_resp.status(), StatusCode::BAD_REQUEST);
    let no_target_body: Value = no_target_resp.json().await.unwrap();
    assert!(
        no_target_body["message"]
            .as_str()
            .unwrap_or_default()
            .contains("Select a target"),
        "expected missing-target rejection message, got {no_target_body}"
    );

    // 3. Selecting the door via `set-selection` and casting with `aim: { "kind": "normal" }`
    // hydrates the door selection and dispatches `CastTargetedSpell` onto the door.
    http.post(format!("{base}/v1/command"))
        .json(&json!({
            "command": { "kind": "set-selection", "guid": door_guid.0 }
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    let cast_resp: Value = http
        .post(format!("{base}/v1/command"))
        .json(&json!({
            "command": {
                "kind": "cast-spell",
                "spellId": WEAKEN_LOCK_SPELL,
                "aim": { "kind": "normal" }
            }
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cast_resp["accepted"], true);
}

#[tokio::test]
async fn inventory_exposes_pending_item_count_for_unmaterialized_world_container_contents() {
    use holtburger_common::Quaternion;
    use holtburger_common::properties::InventoryEntryKind;
    use holtburger_core::ClientCommand;
    use holtburger_protocol::messages::{
        GameEvent, GameEventMessage, GameMessage, ViewContentsEventData, ViewContentsEventItem,
    };

    let corpse_guid = Guid(0x8008_0001);
    let ready_loot = Guid(0x8008_0002);
    let pending_loot = Guid(0x8008_0003);
    let pos = WorldPosition {
        landblock_id: Guid(0x00A4_0100),
        coords: Vector3::new(5.0, 5.0, 0.0),
        rotation: Quaternion::identity(),
    };

    let fixture = spawn_synthetic_client_with(move |client| {
        let player = client.world_mut().player.guid;
        let world = client.world_mut();
        let mut corpse = Entity::new(corpse_guid, "Corpse of Lab Guardian".into(), pos);
        corpse.flags = ObjectDescriptionFlag::CORPSE;
        corpse.set_int_prop(PropertyInt::ItemsCapacity, 102);
        world.entities.insert(corpse);

        // Server announces 2 items in the corpse; only `ready_loot` has received CreateObject so far.
        world.handle_message(&GameMessage::GameEvent(Box::new(GameEventMessage {
            target: player,
            sequence: 1,
            event: GameEvent::ViewContents(Box::new(ViewContentsEventData {
                container: corpse_guid,
                items: vec![
                    ViewContentsEventItem {
                        guid: ready_loot,
                        container_type: InventoryEntryKind::Item,
                    },
                    ViewContentsEventItem {
                        guid: pending_loot,
                        container_type: InventoryEntryKind::Item,
                    },
                ],
            })),
        })));
        world.confirm_world_container(corpse_guid);

        let mut key = Entity::new(ready_loot, "Lab Key".into(), WorldPosition::default());
        key.wcid = Some(36601);
        key.set_iid_prop(PropertyInstanceId::Container, corpse_guid);
        world.add_entity(key);
    });
    fixture
        .handle
        .send_user_acknowledged(ClientCommand::RequestCurrentApplicationState)
        .await
        .unwrap();

    let server = start_server(
        fixture.handle.clone(),
        LiveApiServerConfig {
            client_kind: "h3d",
            port: 0,
            catalogs: None,
            ui: None,
            hud: None,
            discovery_dir: None,
            write_discovery: false,
        },
    )
    .await
    .unwrap();
    let http = reqwest::Client::new();

    let inv: Value = http
        .get(format!("{}/v1/inventory", server.base_url()))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(inv["openWorldContainer"], corpse_guid.0);
    let corpse_view = inv["containers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["guid"] == corpse_guid.0)
        .expect("corpse container present");
    assert_eq!(corpse_view["items"].as_array().unwrap().len(), 1);
    assert_eq!(corpse_view["items"][0]["guid"], ready_loot.0);
    assert_eq!(corpse_view["items"][0]["name"], "Lab Key");
    assert_eq!(corpse_view["pendingItemCount"], 1);
}

#[tokio::test]
async fn entity_detail_flattens_summary_and_exposes_cached_inspection_after_appraisal() {
    use holtburger_common::Quaternion;
    use holtburger_common::properties::PropertyBool;
    use holtburger_core::ClientCommand;
    use holtburger_protocol::messages::object::events::{
        IdentifyObjectResponseEventData, IdentifyResponseFlags,
    };
    use holtburger_protocol::messages::{GameEvent, GameEventMessage, GameMessage};

    let unappraised_door = Guid(0x7009_0098);
    let appraised_door = Guid(0x7009_0099);

    let fixture = spawn_synthetic_client_with(move |client| {
        let player = client.world_mut().player.guid;
        let pos = WorldPosition {
            landblock_id: Guid(0x00A4_038B),
            coords: Vector3::new(10.0, 10.0, 0.0),
            rotation: Quaternion::identity(),
        };
        let world = client.world_mut();
        for (guid, name) in [
            (unappraised_door, "Unappraised Door"),
            (appraised_door, "Lab Door"),
        ] {
            let mut door = Entity::new(guid, name.into(), pos);
            door.wcid = Some(36602);
            door.set_int_prop(PropertyInt::ItemType, ItemType::MISC.bits() as i32);
            door.flags = ObjectDescriptionFlag::OPENABLE;
            world.entities.insert(door);
        }

        let mut props = holtburger_common::properties::WorldObjectProperties::default();
        props.bools.insert(PropertyBool::Locked, true);
        props.ints.insert(PropertyInt::ResistLockpick, 350);
        world.handle_message(&GameMessage::GameEvent(Box::new(GameEventMessage {
            target: player,
            sequence: 1,
            event: GameEvent::IdentifyObjectResponse(Box::new(IdentifyObjectResponseEventData {
                object_guid: appraised_door,
                flags: IdentifyResponseFlags::empty(),
                success: true,
                properties: props,
                armor_profile: None,
                creature_profile: None,
                weapon_profile: None,
                hook_profile: None,
                armor_levels: None,
                spell_book: Vec::new(),
                armor_highlight: None,
                armor_color: None,
                weapon_highlight: None,
                weapon_color: None,
                resist_highlight: None,
                resist_color: None,
            })),
        })));
    });
    fixture
        .handle
        .send_user_acknowledged(ClientCommand::RequestCurrentApplicationState)
        .await
        .unwrap();

    let server = start_server(
        fixture.handle.clone(),
        LiveApiServerConfig {
            client_kind: "h3d",
            port: 0,
            catalogs: None,
            ui: None,
            hud: None,
            discovery_dir: None,
            write_discovery: false,
        },
    )
    .await
    .unwrap();
    let http = reqwest::Client::new();
    let base = server.base_url();

    // Unappraised entity: summary fields flattened at top level, inspection is null.
    let before: Value = http
        .get(format!(
            "{base}/v1/entities/{}?properties=true",
            unappraised_door.0
        ))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(before["guid"], unappraised_door.0);
    assert_eq!(before["name"], "Unappraised Door");
    assert!(before.get("summary").is_none());
    assert!(before["facts"].is_object());
    assert!(before["inspection"].is_null());
    assert_eq!(before["properties"]["strings"]["Name"], "Unappraised Door");

    // Appraised entity: top-level name, facts, and cached inspection are all populated.
    let after: Value = http
        .get(format!(
            "{base}/v1/entities/{}?properties=true",
            appraised_door.0
        ))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after["guid"], appraised_door.0);
    assert_eq!(after["name"], "Lab Door");
    assert!(after.get("summary").is_none());
    assert_eq!(after["facts"]["isLocked"], true);
    assert_eq!(after["facts"]["lockDifficulty"], 350);
    assert_eq!(after["inspection"]["guid"], appraised_door.0);
    assert_eq!(after["inspection"]["name"], "Lab Door");
}

#[tokio::test]
async fn stop_movement_cancels_active_drive_pulse_and_steering_through_full_drive_stop() {
    let fixture = spawn_synthetic_client();
    let engine = engine_default(&fixture.handle);

    // 1. Start local steering, then cancel via `ApiCommand::StopMovement` (routed through
    //    `PlayerDriveIntent::Stop`), verifying the steering finishes with `Cancelled`.
    let seq_before = engine.event_log().latest_seq();
    let steer_resp = engine
        .execute(
            ApiCommand::Steer(LocalSteeringRequest {
                goal: LocalSteeringGoal::MoveTo {
                    destination: WorldPosition {
                        landblock_id: Guid(0),
                        coords: Vector3::new(15.0, 0.0, 0.0),
                        rotation: Default::default(),
                    },
                    arrival_distance: 1.0,
                    gait: holtburger_core::client::movement_types::Gait::Run,
                    final_heading: None,
                },
                stuck_timeout_ms: 1_500,
                max_duration_ms: Some(5_000),
            }),
            WaitPolicy::default(),
        )
        .await
        .expect("steer accepted");
    assert!(steer_resp.accepted);

    let stop_resp = engine
        .execute(ApiCommand::StopMovement, WaitPolicy::default())
        .await
        .expect("stop-movement accepted");
    assert!(stop_resp.accepted);

    let movement_topics = std::collections::HashSet::from([ApiEventTopic::Movement]);
    let nav_events = engine
        .event_log()
        .poll(seq_before, Some(&movement_topics), 16, 500)
        .await;
    assert!(
        nav_events.events.iter().any(|env| matches!(
            &env.event,
            ApiEvent::NavigationFinished { finished }
                if finished.outcome == LocalNavigationOutcome::Cancelled
        )),
        "stop-movement must cancel active steering: {:?}",
        nav_events.events
    );

    // 2. Start a bounded manual drive pulse and cancel it cleanly via `ApiCommand::StopMovement`.
    let drive_resp = engine
        .execute(
            ApiCommand::DrivePulse(holtburger_live_api::types::DrivePulseSpec {
                gait: holtburger_core::client::movement_types::Gait::Run,
                longitudinal: Some(
                    holtburger_core::client::movement_types::LongitudinalMotion::Forward,
                ),
                lateral: None,
                turning: None,
                duration_ms: 1500,
            }),
            WaitPolicy::default(),
        )
        .await
        .expect("drive-pulse accepted");
    assert!(drive_resp.accepted);

    let stop_drive_resp = engine
        .execute(ApiCommand::StopMovement, WaitPolicy::default())
        .await
        .expect("stop-movement after drive-pulse accepted");
    assert!(stop_drive_resp.accepted);
}

#[tokio::test]
async fn entities_world_only_filters_stale_dungeon_and_preserves_distance_while_runtime_pose_suspended()
 {
    let frore_mob = Guid(0x8820_0001);
    let stale_cavern_mob = Guid(0x8820_0002);

    let fixture = spawn_synthetic_client_with(|client| {
        let player = client.world_mut().player.guid;
        // Player arrived in Frore (0x0138) and runtime bodies are still suspended right after
        // the portal transition while authoritative pose holds the Frore arrival position.
        client.seed_synthetic_player(
            player,
            "PortalRunner",
            world_pos(0x0138_0100, 10.0, 10.0, 0.0),
        );
        let world = client.world_mut();
        world.suspend_runtime_bodies(holtburger_world::RuntimeBodyResetCause::TeleportOrWorldReset);

        let mut current = Entity::new(
            frore_mob,
            "Frost Golem".into(),
            world_pos(0x0138_0102, 14.0, 13.0, 0.0),
        );
        current.flags = ObjectDescriptionFlag::ATTACKABLE;
        current.set_int_prop(PropertyInt::ItemType, ItemType::CREATURE.bits() as i32);
        world.add_entity(current);

        let mut stale = Entity::new(
            stale_cavern_mob,
            "Stale Cavern Shadow".into(),
            world_pos(0x015d_0105, 11.0, 10.0, 0.0),
        );
        stale.flags = ObjectDescriptionFlag::ATTACKABLE;
        stale.set_int_prop(PropertyInt::ItemType, ItemType::CREATURE.bits() as i32);
        world.add_entity(stale);
    });

    let engine = engine_default(&fixture.handle);

    let world_only = engine
        .entities(EntityFilter {
            world_only: true,
            ..Default::default()
        })
        .await
        .unwrap();
    let guids: Vec<Guid> = world_only.iter().map(|e| e.guid).collect();
    assert!(
        guids.contains(&frore_mob),
        "current dungeon entity must be listed: {guids:?}"
    );
    assert!(
        !guids.contains(&stale_cavern_mob),
        "stale prior-dungeon entity must be filtered out of worldOnly: {guids:?}"
    );
    let golem = world_only.iter().find(|e| e.guid == frore_mob).unwrap();
    let dist = golem.distance_to_self.expect(
        "distance must fall back to authoritative player pose while runtime body suspended",
    );
    assert!(
        (dist - 5.0).abs() < 1e-3,
        "expected 5.0m distance from (10,10,0) to (14,13,0), got {dist}"
    );

    let detail = engine.entity_detail(frore_mob, false).await.unwrap();
    assert!(
        detail
            .summary
            .distance_to_self
            .is_some_and(|d| (d - 5.0).abs() < 1e-3),
        "entity_detail must also preserve distance while runtime body suspended: {detail:?}"
    );

    // Cross-dungeon stale entity in a distant landblock must omit distance_to_self rather than
    // reporting a bogus multi-kilometer coordinate delta across unrelated dungeons.
    let stale_detail = engine.entity_detail(stale_cavern_mob, false).await.unwrap();
    assert_eq!(
        stale_detail.summary.distance_to_self, None,
        "stale prior-dungeon entity must not report cross-world distance: {stale_detail:?}"
    );
}

#[tokio::test]
async fn use_entity_settled_on_locked_door_reports_typed_locked_outcome() {
    use holtburger_core::client::lock_feedback::OPEN_FAIL_DUE_TO_LOCK_SOUND;
    use holtburger_core::client::types::{
        BusyOperationKind, BusyOperationResult, ClientDynamicSoundCue,
    };
    use holtburger_protocol::errors::WeenieError;

    let locked_door = Guid(0x8830_0001);
    let unlocked_door = Guid(0x8830_0002);

    let spawn_door_fixture = || {
        spawn_synthetic_client_with(|client| {
            let player = client.world_mut().player.guid;
            let origin = world_pos(0x0138_0100, 10.0, 10.0, 0.0);
            client.seed_synthetic_player(player, "LockTester", origin);
            let world = client.world_mut();
            for (guid, name) in [(locked_door, "Crypt Door"), (unlocked_door, "Hallway Door")] {
                let mut door = Entity::new(guid, name.into(), origin);
                door.flags = ObjectDescriptionFlag::DOOR;
                world.add_entity(door);
            }
        })
    };

    // 1. Standard lock rejection: OpenFailDueToLock sound + BusyOperationFinished::Failed.
    let fixture = spawn_door_fixture();
    let engine = engine_default(&fixture.handle);
    let event_tx = fixture.event_tx.clone();
    let emit_locked = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(25)).await;
        let _ = event_tx.send(ClientViewEvent::DynamicSoundCue(ClientDynamicSoundCue {
            guid: locked_door,
            generation: 0,
            world_generation: 0,
            sound_id: OPEN_FAIL_DUE_TO_LOCK_SOUND,
            volume: 1.0,
        }));
        let _ = event_tx.send(ClientViewEvent::BusyOperationFinished {
            operation: BusyOperationKind::Use,
            result: BusyOperationResult::Failed {
                message: "The Crypt Door is locked".into(),
            },
        });
    });
    let resp = engine
        .execute(
            ApiCommand::UseEntity {
                guid: locked_door,
                unrestricted: false,
            },
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(2_000),
            },
        )
        .await
        .unwrap();
    emit_locked.await.unwrap();
    assert!(resp.settled);
    match resp.outcome {
        Some(CommandOutcome::Busy(busy)) => {
            assert!(!busy.succeeded);
            assert_eq!(busy.locked, Some(true));
            assert_eq!(busy.error.as_deref(), Some("The Crypt Door is locked"));
        }
        other => panic!("expected busy outcome with locked=true, got {other:?}"),
    }

    // 2. Trailing lock signal (UseDone(None) followed immediately by buffered OpenFailDueToLock).
    let fixture = spawn_door_fixture();
    let engine = engine_default(&fixture.handle);
    let event_tx = fixture.event_tx.clone();
    let emit_trailing = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(25)).await;
        let _ = event_tx.send(ClientViewEvent::BusyOperationFinished {
            operation: BusyOperationKind::Use,
            result: BusyOperationResult::Completed {
                error: WeenieError::None,
                parameter: None,
            },
        });
        let _ = event_tx.send(ClientViewEvent::DynamicSoundCue(ClientDynamicSoundCue {
            guid: locked_door,
            generation: 0,
            world_generation: 0,
            sound_id: OPEN_FAIL_DUE_TO_LOCK_SOUND,
            volume: 1.0,
        }));
    });
    let resp = engine
        .execute(
            ApiCommand::UseEntity {
                guid: locked_door,
                unrestricted: false,
            },
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(2_000),
            },
        )
        .await
        .unwrap();
    emit_trailing.await.unwrap();
    assert!(resp.settled);
    match resp.outcome {
        Some(CommandOutcome::Busy(busy)) => {
            assert!(!busy.succeeded);
            assert_eq!(busy.locked, Some(true));
            assert!(busy.error.is_some());
        }
        other => panic!("expected trailing lock rejection to set locked=true, got {other:?}"),
    }

    // 3. Unlocked door succeeds cleanly with `locked: None`.
    let fixture = spawn_door_fixture();
    let engine = engine_default(&fixture.handle);
    let event_tx = fixture.event_tx.clone();
    let emit_unlocked = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(25)).await;
        let _ = event_tx.send(ClientViewEvent::BusyOperationFinished {
            operation: BusyOperationKind::Use,
            result: BusyOperationResult::Completed {
                error: WeenieError::None,
                parameter: None,
            },
        });
    });
    let resp = engine
        .execute(
            ApiCommand::UseEntity {
                guid: unlocked_door,
                unrestricted: false,
            },
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(2_000),
            },
        )
        .await
        .unwrap();
    emit_unlocked.await.unwrap();
    assert!(resp.settled);
    match resp.outcome {
        Some(CommandOutcome::Busy(busy)) => {
            assert!(busy.succeeded);
            assert_eq!(busy.locked, None);
            assert_eq!(busy.error, None);
        }
        other => panic!("expected unlocked door to succeed without locked flag, got {other:?}"),
    }

    // 4. Open world door mirrors live `!blocks_movement` in both `facts.isOpen` and cached
    //    `inspection.item.status.isOpen` even when appraised `PropertyBool::Open` is stale `false`.
    let open_door = Guid(0x8830_0003);
    let fixture = spawn_synthetic_client_with(|client| {
        use holtburger_common::properties::{
            PhysicsState, PropertyBool, WorldObjectPropertyAccessorsMut as _,
        };
        let player = client.world_mut().player.guid;
        let origin = world_pos(0x0138_0100, 10.0, 10.0, 0.0);
        client.seed_synthetic_player(player, "DoorInspector", origin);
        let world = client.world_mut();
        let mut door = Entity::new(open_door, "Aetherium Vault".into(), origin);
        door.flags = ObjectDescriptionFlag::DOOR | ObjectDescriptionFlag::STUCK;
        door.set_bool_prop(PropertyBool::Open, false);
        door.physics = holtburger_world::EntityPhysicsRuntimeState::reconciled(
            holtburger_world::resolve_effective_entity_physics_state(
                PhysicsState::ETHEREAL
                    | PhysicsState::REPORT_COLLISIONS
                    | PhysicsState::IGNORE_COLLISIONS,
            ),
        );
        door.inspection_supplement =
            Some(holtburger_world::inspection::InspectionSupplement::default());
        world.add_entity(door);
    });
    let engine = engine_default(&fixture.handle);
    let detail = engine.entity_detail(open_door, false).await.unwrap();
    let facts = detail.summary.facts.expect("door facts present");
    assert_eq!(facts.is_open, Some(true));
    assert!(!facts.blocks_movement);
    let inspection = detail.inspection.expect("cached inspection present");
    assert_eq!(
        inspection
            .details
            .get("status")
            .and_then(|status| status.get("isOpen"))
            .and_then(|v| v.as_bool()),
        Some(true),
        "inspection.details.status.isOpen must mirror live world-door !blocksMovement: {inspection:?}"
    );
}

#[tokio::test]
async fn close_container_settled_waits_for_confirmation_and_handles_already_closed() {
    let container_guid = Guid(0x701A_E020);
    let fixture = spawn_synthetic_client_with(|client| {
        let player = client.world_mut().player.guid;
        let origin = world_pos(0x01AE_01EA, 10.0, 10.0, 0.0);
        client.seed_synthetic_player(player, "Crafter", origin);
        let world = client.world_mut();
        let mut container = Entity::new(container_guid, "Wheelbarrow".into(), origin);
        container.flags = ObjectDescriptionFlag::OPENABLE;
        world.add_entity(container);
        world.confirm_world_container(container_guid);
    });
    let engine = engine_default(&fixture.handle);

    // 1. Open container waits for `WorldContainerClosed` confirmation before settling.
    let tx = fixture.event_tx.clone();
    let confirm = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        let _ = tx.send(ClientViewEvent::WorldContainerClosed {
            guid: container_guid,
        });
    });
    let resp = engine
        .execute(
            ApiCommand::CloseContainer {
                guid: container_guid,
            },
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(2_000),
            },
        )
        .await
        .unwrap();
    confirm.await.unwrap();
    assert!(resp.accepted);
    assert!(resp.settled);
    assert!(!resp.timed_out);
    match resp.outcome {
        Some(CommandOutcome::CloseContainer(outcome)) => {
            assert_eq!(outcome.guid, container_guid);
            assert_eq!(outcome.settled_by, "closed");
        }
        other => panic!("expected CloseContainer outcome, got {other:?}"),
    }

    // 2. Closing a container that is neither open nor closing settles immediately as `already-closed`.
    let already_closed_guid = Guid(0x701A_E021);
    let resp2 = engine
        .execute(
            ApiCommand::CloseContainer {
                guid: already_closed_guid,
            },
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(2_000),
            },
        )
        .await
        .unwrap();
    assert!(resp2.settled);
    match resp2.outcome {
        Some(CommandOutcome::CloseContainer(outcome)) => {
            assert_eq!(outcome.guid, already_closed_guid);
            assert_eq!(outcome.settled_by, "already-closed");
        }
        other => panic!("expected already-closed CloseContainer outcome, got {other:?}"),
    }
}

#[tokio::test]
async fn use_entity_portal_surfaces_structured_weenie_error_for_busy_and_detached_rejections() {
    use holtburger_core::{BusyOperationKind, BusyOperationResult};
    use holtburger_protocol::errors::WeenieError;

    let portal_guid = Guid(0x78A0_2091);
    let make_fixture = || {
        spawn_synthetic_client_with(|client| {
            let player = client.world_mut().player.guid;
            let origin = world_pos(0x00A9_0100, 10.0, 10.0, 0.0);
            client.seed_synthetic_player(player, "Quester", origin);
            let mut portal = Entity::new(portal_guid, "Mite Maze".into(), origin);
            portal.flags = ObjectDescriptionFlag::PORTAL;
            client.world_mut().add_entity(portal);
        })
    };

    // 1. BusyOperationFinished carrying WeenieError exposes structured weenieError.
    let fixture = make_fixture();
    let engine = engine_default(&fixture.handle);
    let tx = fixture.event_tx.clone();
    let emit = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        let _ = tx.send(ClientViewEvent::BusyOperationFinished {
            operation: BusyOperationKind::Use,
            result: BusyOperationResult::Completed {
                error: WeenieError::YouMustCompleteQuestToUsePortal,
                parameter: None,
            },
        });
    });
    let resp = engine
        .execute(
            ApiCommand::UseEntity {
                guid: portal_guid,
                unrestricted: false,
            },
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(2_000),
            },
        )
        .await
        .unwrap();
    emit.await.unwrap();
    assert!(resp.settled);
    match resp.outcome {
        Some(CommandOutcome::Busy(busy)) => {
            assert!(!busy.succeeded);
            assert_eq!(
                busy.weenie_error.as_deref(),
                Some("YouMustCompleteQuestToUsePortal")
            );
            assert!(
                busy.error
                    .as_deref()
                    .is_some_and(|msg| msg.to_ascii_lowercase().contains("quest")),
                "expected quest error text, got {:?}",
                busy.error
            );
        }
        other => panic!("expected Busy outcome, got {other:?}"),
    }

    // 2. Detached WeenieError arriving right after UseDone(None) fails fast on portal use.
    let fixture2 = make_fixture();
    let engine2 = engine_default(&fixture2.handle);
    let tx2 = fixture2.event_tx.clone();
    let emit2 = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        let _ = tx2.send(ClientViewEvent::BusyOperationFinished {
            operation: BusyOperationKind::Use,
            result: BusyOperationResult::Completed {
                error: WeenieError::None,
                parameter: None,
            },
        });
        tokio::time::sleep(Duration::from_millis(25)).await;
        let _ = tx2.send(ClientViewEvent::WeenieError {
            error: WeenieError::YouMustCompleteQuestToUsePortal,
            parameter: None,
        });
    });
    let resp2 = engine2
        .execute(
            ApiCommand::UseEntity {
                guid: portal_guid,
                unrestricted: false,
            },
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(2_000),
            },
        )
        .await
        .unwrap();
    emit2.await.unwrap();
    assert!(resp2.settled);
    match resp2.outcome {
        Some(CommandOutcome::Busy(busy)) => {
            assert!(!busy.succeeded);
            assert_eq!(
                busy.weenie_error.as_deref(),
                Some("YouMustCompleteQuestToUsePortal")
            );
            assert_eq!(busy.teleported, None);
        }
        other => panic!("expected failed portal Busy outcome, got {other:?}"),
    }
}

#[tokio::test]
async fn cast_spell_teleport_spells_settle_on_in_world_arrival() {
    use holtburger_core::client::types::SpellCastAim;
    use holtburger_core::{
        BusyOperationKind, BusyOperationResult, ClientLifecycleState, ClientWorldActivationCause,
    };
    use holtburger_protocol::errors::WeenieError;
    use holtburger_world::spell::{MagicSchool, SpellExtrasInfo, SpellInfo};

    let make_spell = |name: &str, meta_spell_type: u32| SpellInfo {
        name: name.into(),
        description: String::new(),
        school: MagicSchool::ItemEnchantment,
        icon_id: 0,
        category: 0,
        bitfield: 0x8, // self-targeted
        base_mana: 10,
        base_range_constant: 0.0,
        base_range_mod: 0.0,
        power: 1,
        spell_economy_mod: 1.0,
        formula_version: 1,
        component_loss: 0.0,
        meta_spell_type,
        meta_spell_id: 0,
        extras: SpellExtrasInfo::None,
        components: [0; 8],
        caster_effect: 0,
        target_effect: 0,
        fizzle_effect: 0,
        recovery_interval: 0.0,
        recovery_amount: 0.0,
        display_order: 0,
        non_component_target_type: 0,
        mana_mod: 0,
    };

    for (spell_id, name, meta_spell_type, send_use_done_first) in [
        (5175_u32, "Facility Hub Recall", 8_u32, false),
        (2645_u32, "Portal Recall", 6_u32, true),
    ] {
        let fixture = spawn_synthetic_client_with(move |client| {
            let player = client.world_mut().player.guid;
            let origin = world_pos(0x00A9_0100, 10.0, 10.0, 0.0);
            client.seed_synthetic_player(player, "Mage", origin);
            client
                .world_mut()
                .player_entity_mut()
                .expect("seeded player entity")
                .set_int_prop(PropertyInt::CombatMode, CombatMode::Magic as i32);
            let mut catalog = (*client.world_mut().spell_catalog).clone();
            catalog
                .spells
                .insert(spell_id, make_spell(name, meta_spell_type));
            client.world_mut().spell_catalog = std::sync::Arc::new(catalog);
            client.world_mut().player.spells.insert(spell_id, 1.0);
        });
        let engine = engine_default(&fixture.handle);
        let tx = fixture.event_tx.clone();
        let emit = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            if send_use_done_first {
                let _ = tx.send(ClientViewEvent::BusyOperationFinished {
                    operation: BusyOperationKind::SpellCast,
                    result: BusyOperationResult::Completed {
                        error: WeenieError::None,
                        parameter: None,
                    },
                });
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            let _ = tx.send(ClientViewEvent::LifecycleChanged(
                ClientLifecycleState::PortalSpace {
                    world_generation: 2,
                    cause: ClientWorldActivationCause::Teleport,
                },
            ));
            tokio::time::sleep(Duration::from_millis(25)).await;
            let _ = tx.send(ClientViewEvent::LifecycleChanged(
                ClientLifecycleState::InWorld,
            ));
        });
        let resp = engine
            .execute(
                ApiCommand::CastSpell(holtburger_live_api::CastSpellCommand {
                    spell_id,
                    aim: SpellCastAim::Normal { selection: None },
                }),
                WaitPolicy {
                    until: WaitUntil::Settled,
                    timeout_ms: Some(2_000),
                },
            )
            .await
            .unwrap();
        emit.await.unwrap();
        assert!(resp.settled, "spell {spell_id} ({name}) should settle");
        assert!(!resp.timed_out, "spell {spell_id} ({name}) timed out");
        match resp.outcome {
            Some(CommandOutcome::Busy(busy)) => {
                assert!(busy.succeeded, "spell {spell_id} ({name}) should succeed");
                assert_eq!(busy.teleported, Some(true));
                assert_eq!(busy.error, None);
            }
            other => panic!("expected succeeded teleport Busy outcome for {name}, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn cast_spell_in_peace_mode_fails_fast_instead_of_timing_out() {
    use holtburger_core::client::types::SpellCastAim;
    use holtburger_world::spell::{MagicSchool, SpellExtrasInfo, SpellInfo};

    const TELEPORT_SPELL_ID: u32 = 3865;
    let fixture = spawn_synthetic_client_with(move |client| {
        let player = client.world_mut().player.guid;
        let origin = world_pos(0x00A9_0100, 10.0, 10.0, 0.0);
        client.seed_synthetic_player(player, "Mage", origin);
        client
            .world_mut()
            .player_entity_mut()
            .expect("seeded player entity")
            .set_int_prop(PropertyInt::CombatMode, CombatMode::NonCombat as i32);
        let mut catalog = (*client.world_mut().spell_catalog).clone();
        catalog.spells.insert(
            TELEPORT_SPELL_ID,
            SpellInfo {
                name: "Primary Portal Recall".into(),
                description: String::new(),
                school: MagicSchool::ItemEnchantment,
                icon_id: 0,
                category: 0,
                bitfield: 0x8,
                base_mana: 10,
                base_range_constant: 0.0,
                base_range_mod: 0.0,
                power: 1,
                spell_economy_mod: 1.0,
                formula_version: 1,
                component_loss: 0.0,
                meta_spell_type: 6,
                meta_spell_id: 0,
                extras: SpellExtrasInfo::None,
                components: [0; 8],
                caster_effect: 0,
                target_effect: 0,
                fizzle_effect: 0,
                recovery_interval: 0.0,
                recovery_amount: 0.0,
                display_order: 0,
                non_component_target_type: 0,
                mana_mod: 0,
            },
        );
        client.world_mut().spell_catalog = std::sync::Arc::new(catalog);
        client
            .world_mut()
            .player
            .spells
            .insert(TELEPORT_SPELL_ID, 1.0);
    });
    let engine = engine_default(&fixture.handle);
    let started = std::time::Instant::now();
    let err = engine
        .execute(
            ApiCommand::CastSpell(holtburger_live_api::CastSpellCommand {
                spell_id: TELEPORT_SPELL_ID,
                aim: SpellCastAim::Untargeted,
            }),
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(5_000),
            },
        )
        .await
        .expect_err("cast-spell in peace mode must fail fast instead of timing out");
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "peace-mode cast-spell should fail fast, took {:?}",
        started.elapsed()
    );
    assert!(
        err.message.contains("Magic combat mode"),
        "unexpected error: {err:?}"
    );
}

#[tokio::test]
async fn use_entity_portal_iteleported_settles_as_succeeded_teleported() {
    use holtburger_core::{
        ActionResultReason, ActionResultSource, BusyOperationKind, BusyOperationResult,
        ClientLifecycleState, ClientWorldActivationCause,
    };
    use holtburger_protocol::errors::WeenieError;

    let portal_guid = Guid(0x78A0_2091);
    let fixture = spawn_synthetic_client_with(move |client| {
        let player = client.world_mut().player.guid;
        let origin = world_pos(0x019A_0237, 10.0, 10.0, 0.0);
        client.seed_synthetic_player(player, "Runner", origin);
        let mut portal = Entity::new(
            portal_guid,
            "Crater Pathway".into(),
            world_pos(0x019A_0237, 11.5, 10.0, 0.0),
        );
        portal.flags = ObjectDescriptionFlag::PORTAL;
        portal.set_int_prop(PropertyInt::ItemType, ItemType::PORTAL.bits() as i32);
        client.world_mut().add_entity(portal);
    });
    let engine = engine_default(&fixture.handle);
    let tx = fixture.event_tx.clone();
    let emit = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        // Mirrors retail portal-use sequence: informational `ITeleported` arrives right before
        // `UseDone(None)` and ~15ms before `PortalSpace`.
        let _ = tx.send(ClientViewEvent::ActionResult {
            source: ActionResultSource::Wire,
            reason: ActionResultReason::Weenie(WeenieError::ITeleported, None),
        });
        let _ = tx.send(ClientViewEvent::BusyOperationFinished {
            operation: BusyOperationKind::Use,
            result: BusyOperationResult::Completed {
                error: WeenieError::None,
                parameter: None,
            },
        });
        tokio::time::sleep(Duration::from_millis(15)).await;
        let _ = tx.send(ClientViewEvent::LifecycleChanged(
            ClientLifecycleState::PortalSpace {
                world_generation: 2,
                cause: ClientWorldActivationCause::Teleport,
            },
        ));
    });
    let resp = engine
        .execute(
            ApiCommand::UseEntity {
                guid: portal_guid,
                unrestricted: false,
            },
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(2_000),
            },
        )
        .await
        .unwrap();
    emit.await.unwrap();
    assert!(resp.settled);
    assert!(!resp.timed_out);
    match resp.outcome {
        Some(CommandOutcome::Busy(busy)) => {
            assert!(busy.succeeded, "portal use should succeed: {busy:?}");
            assert_eq!(busy.teleported, Some(true));
            assert_eq!(busy.error, None);
            assert_eq!(busy.weenie_error, None);
        }
        other => panic!("expected succeeded teleport Busy outcome, got {other:?}"),
    }
}

#[tokio::test]
async fn entity_facts_exposes_reports_collisions_for_visible_ethereal_floor_hazards() {
    let lava_guid = Guid(0x701F_5001);
    let decor_guid = Guid(0x701F_5002);
    let fixture = spawn_synthetic_client_with(move |client| {
        let player = client.world_mut().player.guid;
        let origin = world_pos(0x01F5_01E3, 10.0, 10.0, -6.0);
        client.seed_synthetic_player(player, "Scout", origin);

        let mut lava = Entity::new(
            lava_guid,
            "\"Mag-Ma!\"".into(),
            world_pos(0x01F5_01E3, 12.0, 10.0, -6.0),
        );
        lava.wcid = Some(5489);
        lava.set_int_prop(PropertyInt::ItemType, ItemType::MISC.bits() as i32);
        lava.physics
            .reconcile(holtburger_world::resolve_effective_entity_physics_state(
                PhysicsState::ETHEREAL | PhysicsState::REPORT_COLLISIONS,
            ));
        client.world_mut().add_entity(lava);

        let mut decor = Entity::new(
            decor_guid,
            "Decorative Rug".into(),
            world_pos(0x01F5_01E3, 14.0, 10.0, -6.0),
        );
        decor.set_int_prop(PropertyInt::ItemType, ItemType::MISC.bits() as i32);
        decor
            .physics
            .reconcile(holtburger_world::resolve_effective_entity_physics_state(
                PhysicsState::ETHEREAL,
            ));
        client.world_mut().add_entity(decor);
    });
    let engine = engine_default(&fixture.handle);
    let lava_detail = engine.entity_detail(lava_guid, false).await.unwrap();
    let lava_facts = lava_detail.summary.facts.expect("lava facts");
    assert!(!lava_facts.blocks_movement);
    assert!(
        lava_facts.reports_collisions,
        "visible ethereal Hotspot should report collisions"
    );

    let decor_detail = engine.entity_detail(decor_guid, false).await.unwrap();
    let decor_facts = decor_detail.summary.facts.expect("decor facts");
    assert!(!decor_facts.blocks_movement);
    assert!(
        !decor_facts.reports_collisions,
        "passive decorative prop should not report collisions"
    );
}

#[tokio::test]
async fn chat_server_command_validates_prefix_and_accepts_wire_json() {
    let fixture = spawn_synthetic_client();
    let engine = engine_default(&fixture.handle);

    for invalid in ["", "   ", "/", "@", "/   ", "@  "] {
        let err = engine
            .execute(
                ApiCommand::Chat {
                    action: ChatCommandSpec::ServerCommand {
                        command: invalid.into(),
                    },
                },
                WaitPolicy::default(),
            )
            .await
            .expect_err("empty or prefix-only server-command must be rejected");
        assert!(
            err.message.contains("server-command"),
            "unexpected error for {invalid:?}: {err:?}"
        );
    }

    for input in [
        "/teledungeon 01D7",
        "@teledungeon 01D7",
        "teledungeon 01D7",
        "  /allegiance info  ",
    ] {
        let parsed: ApiCommand = serde_json::from_value(json!({
            "kind": "chat",
            "action": { "kind": "server-command", "command": input }
        }))
        .expect("server-command JSON should deserialize");
        let resp = engine
            .execute(parsed, WaitPolicy::default())
            .await
            .expect("valid server-command should be accepted");
        assert!(resp.accepted);
    }
}

#[tokio::test]
async fn books_expose_detail_events_and_settled_page_reads() {
    use holtburger_world::book::{BookData, BookPage};

    let book_guid = Guid(0x8000_7701);
    let fixture = spawn_synthetic_client_with(move |client| {
        let mut book_entity =
            Entity::new(book_guid, "Field Journal".into(), WorldPosition::default());
        book_entity.book = Some(BookData {
            author_name: Some("Archivist".into()),
            inscription: Some("Read closely".into()),
            pages: vec![
                BookPage {
                    index: 0,
                    author_name: "Archivist".into(),
                    page_text: Some("Page zero".into()),
                },
                BookPage {
                    index: 1,
                    author_name: "Archivist".into(),
                    page_text: None,
                },
            ],
        });
        client.world_mut().entities.insert(book_entity);
    });
    let engine = LiveApiEngine::start(
        fixture.handle.clone(),
        LiveApiEngineConfig {
            client_kind: "test",
            catalogs: None,
            ui: None,
            hud: None,
        },
    );

    // EntityDetail surfaces opened book contents and unfetched page text as None.
    let detail = engine.entity_detail(book_guid, false).await.unwrap();
    let book_view = detail.book.expect("EntityDetail should expose book");
    assert_eq!(book_view.author_name.as_deref(), Some("Archivist"));
    assert_eq!(book_view.inscription.as_deref(), Some("Read closely"));
    assert_eq!(book_view.page_count, 2);
    assert_eq!(book_view.pages[0].text.as_deref(), Some("Page zero"));
    assert_eq!(book_view.pages[1].text, None);

    // Out-of-range page index fails fast (400) instead of stalling on silent server drop.
    let oob_err = engine
        .execute(
            ApiCommand::ReadBookPage {
                book: book_guid,
                page_index: 2,
            },
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(1_000),
            },
        )
        .await
        .expect_err("out-of-range book page should fail fast");
    assert_eq!(oob_err.code, ApiErrorCode::InvalidRequest);

    // Missing entity fails fast (404).
    let missing_err = engine
        .execute(
            ApiCommand::ReadBookPage {
                book: Guid(0x8000_9999),
                page_index: 0,
            },
            WaitPolicy::default(),
        )
        .await
        .expect_err("unknown book entity should fail fast");
    assert_eq!(missing_err.code, ApiErrorCode::NotFound);

    // Settled read-book-page resolves with page text once EntityBookUpdated arrives.
    let event_tx = fixture.event_tx.clone();
    let emitter = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        let _ = event_tx.send(ClientViewEvent::EntityBookUpdated {
            guid: book_guid,
            book: Box::new(BookData {
                author_name: Some("Archivist".into()),
                inscription: Some("Read closely".into()),
                pages: vec![
                    BookPage {
                        index: 0,
                        author_name: "Archivist".into(),
                        page_text: Some("Page zero".into()),
                    },
                    BookPage {
                        index: 1,
                        author_name: "Archivist".into(),
                        page_text: Some("Hidden lever behind the altar.".into()),
                    },
                ],
            }),
        });
    });

    let settled = engine
        .execute(
            ApiCommand::ReadBookPage {
                book: book_guid,
                page_index: 1,
            },
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(2_000),
            },
        )
        .await
        .expect("read-book-page should settle");
    emitter.await.unwrap();
    assert!(settled.settled);
    assert!(!settled.timed_out);
    match settled.outcome {
        Some(CommandOutcome::BookPage(page)) => {
            assert_eq!(page.book, book_guid);
            assert_eq!(page.page_index, 1);
            assert_eq!(page.author_name, "Archivist");
            assert_eq!(page.text.as_deref(), Some("Hidden lever behind the altar."));
            assert_eq!(page.error, None);
        }
        other => panic!("expected BookPage outcome, got {other:?}"),
    }

    // SummonEnded projects onto the `magic` topic.
    let summon_guid = Guid(0x7000_1234);
    let owner_guid = Guid(0x5000_0001);
    let since = engine.event_log().latest_seq();
    let _ = fixture.event_tx.send(ClientViewEvent::SummonEnded {
        guid: summon_guid,
        instance_sequence: 1,
        owner: owner_guid,
        cause: holtburger_world::summon::SummonEndCause::Death,
    });
    let topics = std::collections::HashSet::from([ApiEventTopic::Magic]);
    let page = engine.poll_events(since, Some(&topics), 16, 500).await;
    assert!(page.events.iter().any(|env| matches!(
        env.event,
        ApiEvent::SummonEnded {
            guid,
            owner,
            cause: holtburger_world::summon::SummonEndCause::Death,
        } if guid == summon_guid && owner == owner_guid
    )));
}

fn spawn_synthetic_client_with_messages(
    player_guid: Guid,
    prepare: impl FnOnce(&mut ClientRuntime),
) -> (
    SyntheticFixture,
    tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
) {
    let mut client = ClientRuntime::synthetic_in_world("test_account", Some("Coldeve".into()));
    client.seed_synthetic_player(player_guid, "TestBot", WorldPosition::default());
    prepare(&mut client);

    let handle = client.create_handle();
    let event_tx = client.view_event_sender();
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let (msg_tx, msg_rx) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(client.run_synthetic_with_messages(shutdown_rx, msg_rx));

    (
        SyntheticFixture {
            handle,
            event_tx,
            shutdown_tx: Some(shutdown_tx),
            task,
        },
        msg_tx,
    )
}

fn seed_carried_pyreal_stack(
    world: &mut holtburger_world::WorldState,
    player_guid: Guid,
    item_guid: Guid,
    stack_size: i32,
    max_stack_size: i32,
) {
    use holtburger_common::properties::InventoryEntryKind;
    use holtburger_protocol::messages::{
        GameEvent, GameEventMessage, GameMessage, InventoryPutObjInContainerEventData,
        ViewContentsEventData,
    };

    world
        .player_entity_mut()
        .unwrap()
        .set_int_prop(PropertyInt::ItemsCapacity, 102);
    let _ = world.handle_message(&GameMessage::GameEvent(Box::new(GameEventMessage {
        target: player_guid,
        sequence: 0,
        event: GameEvent::ViewContents(Box::new(ViewContentsEventData {
            container: player_guid,
            items: Vec::new(),
        })),
    })));
    let mut stack = Entity::new(item_guid, "Pyreal".into(), WorldPosition::default());
    stack.wcid = Some(273);
    stack.set_int_prop(PropertyInt::StackSize, stack_size);
    stack.set_int_prop(PropertyInt::MaxStackSize, max_stack_size);
    stack.set_int_prop(PropertyInt::ItemType, ItemType::MISC.bits() as i32);
    stack.set_iid_prop(PropertyInstanceId::Container, player_guid);
    world.entities.insert(stack);
    let _ = world.handle_message(&GameMessage::GameEvent(Box::new(GameEventMessage {
        target: player_guid,
        sequence: 1,
        event: GameEvent::InventoryPutObjInContainer(Box::new(
            InventoryPutObjInContainerEventData {
                item_guid,
                container_guid: player_guid,
                slot: 0,
                container_type: InventoryEntryKind::Item,
            },
        )),
    })));
}

#[tokio::test]
async fn progression_preview_and_settled_raise_and_train_work_end_to_end() {
    use holtburger_common::properties::PropertyInt64;
    use holtburger_common::stats::{AttributeType, SkillType, TrainingLevel};
    use holtburger_dat::file_type::skill_table::{SkillBase, SkillFormula};
    use holtburger_dat::file_type::{SkillTable, XpTable};
    use holtburger_live_api::sheet_views::{
        ProgressionCommandSpec, ProgressionQuoteOutcomeView, ProgressionUnavailableView,
        StatTargetView,
    };
    use holtburger_protocol::messages::{
        GameMessage, PrivateUpdateAttributeData, PrivateUpdateSkillData,
    };
    use holtburger_protocol::traits::ProtocolPack as _;
    use holtburger_world::stats::{Attribute, Skill};

    let player_guid = Guid(0x5000_0001);
    let (fixture, msg_tx) = spawn_synthetic_client_with_messages(player_guid, |client| {
        let world = client.world_mut();
        world
            .player_entity_mut()
            .unwrap()
            .properties
            .set_int64_prop(PropertyInt64::AvailableExperience, 500);
        world
            .player_entity_mut()
            .unwrap()
            .properties
            .set_int_prop(PropertyInt::AvailableSkillCredits, 4);
        world.xp_table = Arc::new(XpTable {
            attribute_xp_list: vec![0, 100, 300, 600],
            trained_skill_xp_list: vec![0, 50, 150],
            ..XpTable::default()
        });
        let mut skill_table = SkillTable::default();
        skill_table.skill_base_hash.insert(
            SkillType::MeleeDefense as u32,
            SkillBase {
                description: String::new(),
                _align1: (),
                name: "Melee Defense".into(),
                _align2: (),
                icon_id: 0,
                trained_cost: 4,
                specialized_cost: 8,
                category: 1,
                chargen_use: 1,
                min_level: 0,
                formula: SkillFormula {
                    w: 0,
                    x: 1,
                    y: 1,
                    z: 3,
                    attr1: 3,
                    attr2: 4,
                },
                upper_bound: 1.0,
                lower_bound: 0.0,
                learn_mod: 1.0,
            },
        );
        world.skill_table = Arc::new(skill_table);
        world.player.attributes.insert(
            AttributeType::StrengthAttr,
            Attribute {
                attr_type: AttributeType::StrengthAttr,
                ranks: 1,
                max_ranks: 3,
                start: 10,
                spent_xp: 100,
                next_rank_xp: Some(300),
                base: 11,
                current: 11,
                breakdown: Default::default(),
            },
        );
        world.player.skills.insert(
            SkillType::MeleeDefense,
            Skill {
                skill_type: SkillType::MeleeDefense,
                ranks: 0,
                max_ranks: 0,
                init: 0,
                spent_xp: 0,
                next_rank_xp: Some(50),
                base: 0,
                current: 0,
                training: TrainingLevel::Untrained,
                trained_cost: 4,
                specialized_cost: 4,
                breakdown: Default::default(),
            },
        );
    });
    let engine = engine_default(&fixture.handle);

    // 1. Batched preview returns both available and unavailable quotes in one round-trip.
    let preview = engine
        .preview(ApiPreviewRequest::Progression {
            intents: vec![
                ProgressionCommandSpec::Raise {
                    target: StatTargetView::Attribute {
                        attribute: AttributeType::StrengthAttr,
                    },
                    ranks: 1,
                },
                ProgressionCommandSpec::Raise {
                    target: StatTargetView::Attribute {
                        attribute: AttributeType::StrengthAttr,
                    },
                    ranks: 2,
                },
                ProgressionCommandSpec::Train {
                    skill: SkillType::MeleeDefense,
                },
            ],
        })
        .await
        .expect("progression preview should succeed");
    let ApiPreviewResponse::Progression(preview) = preview else {
        panic!("expected Progression preview response");
    };
    assert_eq!(preview.evaluations.len(), 3);
    assert!(matches!(
        &preview.evaluations[0].outcome,
        ProgressionQuoteOutcomeView::Available {
            resulting_ranks: 2,
            xp_spent: 200,
            credits_spent: 0,
            available_xp,
            available_credits: 4,
        } if available_xp == "500"
    ));
    assert!(matches!(
        &preview.evaluations[1].outcome,
        ProgressionQuoteOutcomeView::Available {
            resulting_ranks: 3,
            xp_spent: 500,
            ..
        }
    ));
    assert!(matches!(
        &preview.evaluations[2].outcome,
        ProgressionQuoteOutcomeView::Available {
            credits_spent: 4,
            xp_spent: 0,
            ..
        }
    ));

    // Empty batch rejects with invalid_request.
    let empty_err = engine
        .preview(ApiPreviewRequest::Progression { intents: vec![] })
        .await
        .expect_err("empty progression preview should fail");
    assert_eq!(empty_err.code, ApiErrorCode::InvalidRequest);

    // 2. Settled attribute raise ignores the immediate local guard CharacterSheetUpdated and
    // settles once the server's PrivateUpdateAttribute advances the rank.
    let msg_tx_attr = msg_tx.clone();
    let attr_server = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        let mut bytes = Vec::new();
        GameMessage::PrivateUpdateAttribute(Box::new(PrivateUpdateAttributeData {
            sequence: 1,
            object_guid: None,
            attribute: AttributeType::StrengthAttr as u32,
            ranks: 2,
            start: 10,
            xp: 300,
        }))
        .pack(&mut bytes);
        let _ = msg_tx_attr.send(bytes);
    });

    let raised = engine
        .execute(
            ApiCommand::Progression {
                action: ProgressionCommandSpec::Raise {
                    target: StatTargetView::Attribute {
                        attribute: AttributeType::StrengthAttr,
                    },
                    ranks: 1,
                },
            },
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(2_000),
            },
        )
        .await
        .expect("attribute raise should settle");
    attr_server.await.unwrap();
    assert!(raised.settled);
    match raised.outcome {
        Some(CommandOutcome::Progression(outcome)) => {
            assert!(outcome.succeeded);
            assert_eq!(outcome.previous_ranks, 1);
            assert_eq!(outcome.resulting_ranks, 2);
            assert_eq!(outcome.xp_spent, 200);
            assert_eq!(outcome.credits_spent, 0);
            assert_eq!(outcome.error, None);
        }
        other => panic!("expected Progression outcome, got {other:?}"),
    }

    // 3. Settled skill train advances training level from Untrained to Trained.
    let msg_tx_skill = msg_tx.clone();
    let skill_server = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        let mut bytes = Vec::new();
        GameMessage::PrivateUpdateSkill(Box::new(PrivateUpdateSkillData {
            sequence: 2,
            object_guid: None,
            skill: SkillType::MeleeDefense as u32,
            ranks: 0,
            adjust_pp: 0,
            status: TrainingLevel::Trained as u32,
            xp: 0,
            init: 0,
            resistance: 0,
            last_used: 0.0,
        }))
        .pack(&mut bytes);
        let _ = msg_tx_skill.send(bytes);
    });
    let trained = engine
        .execute(
            ApiCommand::Progression {
                action: ProgressionCommandSpec::Train {
                    skill: SkillType::MeleeDefense,
                },
            },
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(2_000),
            },
        )
        .await
        .expect("skill train should settle");
    skill_server.await.unwrap();
    assert!(trained.settled);
    match trained.outcome {
        Some(CommandOutcome::Progression(outcome)) => {
            assert!(outcome.succeeded);
            assert_eq!(outcome.training, Some(TrainingLevel::Trained));
            assert_eq!(outcome.credits_spent, 4);
        }
        other => panic!("expected Progression outcome for train, got {other:?}"),
    }

    // Re-training an already trained skill fails fast with InvalidRequest.
    let already_err = engine
        .execute(
            ApiCommand::Progression {
                action: ProgressionCommandSpec::Train {
                    skill: SkillType::MeleeDefense,
                },
            },
            WaitPolicy::default(),
        )
        .await
        .expect_err("re-training already trained skill should fail fast");
    assert_eq!(already_err.code, ApiErrorCode::InvalidRequest);

    // Preview reports AlreadyTrained cleanly.
    let retrain_preview = engine
        .preview(ApiPreviewRequest::Progression {
            intents: vec![ProgressionCommandSpec::Train {
                skill: SkillType::MeleeDefense,
            }],
        })
        .await
        .unwrap();
    let ApiPreviewResponse::Progression(retrain_preview) = retrain_preview else {
        panic!("expected Progression preview");
    };
    assert!(matches!(
        retrain_preview.evaluations[0].outcome,
        ProgressionQuoteOutcomeView::Unavailable {
            reason: ProgressionUnavailableView::AlreadyTrained
        }
    ));
}

#[tokio::test]
async fn social_character_and_inventory_preview_parity_commands_work() {
    use holtburger_core::client::inventory_plan::{InventoryIntent, InventoryTarget};
    use holtburger_live_api::types::{
        CorpseConsentCommandSpec, InventoryPreviewView, SquelchCommandSpec,
    };
    use holtburger_world::state::squelch::SquelchScope;

    let player_guid = Guid(0x5000_0001);
    let item_guid = Guid(0x8000_4444);
    let ignored_guid = Guid(0x5000_9999);
    let fixture = spawn_synthetic_client_with(move |client| {
        client.seed_synthetic_player(player_guid, "TestBot", WorldPosition::default());
        let world = client.world_mut();
        let mut squelch = holtburger_world::state::squelch::SquelchState::default();
        squelch.characters.insert(
            ignored_guid,
            holtburger_world::state::squelch::SquelchRecord {
                name: "Spammer".into(),
                account: false,
                filter: holtburger_world::state::squelch::SquelchFilter {
                    words: vec![u32::MAX; 4],
                },
            },
        );
        world.squelch = Some(squelch);
        seed_carried_pyreal_stack(world, player_guid, item_guid, 10, 100);
    });
    let engine = engine_default(&fixture.handle);

    // Inventory preview normalizes split maxAmount to camelCase.
    let inv_preview = engine
        .preview(ApiPreviewRequest::Inventory(InventoryIntent {
            item: item_guid,
            target: InventoryTarget::Split {
                amount: 3,
                container: None,
            },
        }))
        .await
        .expect("inventory preview should succeed");
    assert!(matches!(
        inv_preview,
        ApiPreviewResponse::Inventory {
            outcome: InventoryPreviewView::Split { max_amount: 10 }
        }
    ));

    // Settled set-character-title succeeds.
    let title_resp = engine
        .execute(
            ApiCommand::SetCharacterTitle { title_id: 7 },
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(2_000),
            },
        )
        .await
        .expect("set-character-title should settle");
    assert!(title_resp.settled);
    assert!(matches!(
        title_resp.outcome,
        Some(CommandOutcome::CharacterTitle(ref o)) if o.title_id == 7 && o.succeeded
    ));

    // Incoming corpse consent + character-scoped squelch + suicide + enter-pk-lite are admitted.
    for cmd in [
        ApiCommand::CorpseConsent {
            action: CorpseConsentCommandSpec::ListReceived,
        },
        ApiCommand::CorpseConsent {
            action: CorpseConsentCommandSpec::ClearReceived,
        },
        ApiCommand::CorpseConsent {
            action: CorpseConsentCommandSpec::RemoveReceived {
                player_name: "Asheron".into(),
            },
        },
        ApiCommand::Squelch {
            action: SquelchCommandSpec::Add {
                name: "Spammer".into(),
                scope: SquelchScope::Character,
            },
        },
        ApiCommand::Squelch {
            action: SquelchCommandSpec::Remove {
                guid: Guid(0x5000_9999),
                scope: SquelchScope::Character,
            },
        },
        ApiCommand::Suicide,
        ApiCommand::EnterPkLite,
    ] {
        let resp = engine
            .execute(cmd, WaitPolicy::default())
            .await
            .expect("parity command should be accepted");
        assert!(resp.accepted);
    }
}

#[tokio::test]
async fn housing_query_preview_pay_and_manage_work_end_to_end() {
    use holtburger_live_api::housing_views::{
        HomeKnowledgeView, HousingCommandSpec, HousingManagementActionSpec,
        HousingManagementOutcomeView, HousingOwnership, HousingPaymentPreviewView,
        HousingPaymentPurposeSpec, HousingPreviewOperationSpec,
    };
    use holtburger_protocol::messages::housing::{
        HouseAvailableHouses, HouseData, HousePayment, HouseProfile,
    };
    use holtburger_protocol::messages::{GameEvent, GameEventMessage, GameMessage};
    use holtburger_protocol::traits::ProtocolPack as _;
    use holtburger_world::housing::{HomeKnowledge, HousingCrystal, HousingHome};

    let player_guid = Guid(0x5000_0001);
    let crystal_guid = Guid(0x8000_6100);
    let pyreal_guid = Guid(0x8000_6101);

    let (fixture, msg_tx) = spawn_synthetic_client_with_messages(player_guid, |client| {
        let world = client.world_mut();
        seed_carried_pyreal_stack(world, player_guid, pyreal_guid, 5_000, 25_000);

        let mut crystal_entity = Entity::new(
            crystal_guid,
            "Cottage Crystal".into(),
            WorldPosition::default(),
        );
        crystal_entity.wcid = Some(9515);
        world.entities.insert(crystal_entity);

        let home_data = HouseData {
            buy_time: 1_700_000_000,
            rent_time: 1_700_000_000,
            house_type: 1,
            maintenance_free: false,
            buy: vec![HousePayment {
                required: 100_000,
                paid: 100_000,
                wcid: 273,
                name: "Pyreal".into(),
                plural_name: "Pyreals".into(),
            }],
            rent: vec![HousePayment {
                required: 1_000,
                paid: 0,
                wcid: 273,
                name: "Pyreal".into(),
                plural_name: "Pyreals".into(),
            }],
            position: WorldPosition::default(),
        };
        world.housing.home = HomeKnowledge::Owned {
            home: Box::new(HousingHome::try_from(&home_data).unwrap()),
        };
        let profile = HouseProfile {
            dwelling_id: 42,
            owner: player_guid,
            flags: 1,
            min_level: -1,
            max_level: -1,
            min_allegiance_rank: -1,
            max_allegiance_rank: -1,
            maintenance_free: false,
            house_type: 1,
            owner_name: "TestBot".into(),
            buy: home_data.buy,
            rent: home_data.rent,
        };
        world.housing.crystal = Some(HousingCrystal::from_profile(crystal_guid, &profile).unwrap());
    });
    let engine = engine_default(&fixture.handle);

    // 1. Read snapshot (`GET /v1/housing` / `ApiQuery::Housing`).
    let snapshot = engine
        .housing()
        .await
        .expect("housing snapshot should load");
    assert!(matches!(snapshot.home, HomeKnowledgeView::Owned { .. }));
    let crystal = snapshot.crystal.expect("crystal profile should be exposed");
    assert_eq!(crystal.crystal.crystal, crystal_guid);
    assert_eq!(crystal.ownership, HousingOwnership::Character);
    assert_eq!(crystal.crystal.rent[0].remaining, 1_000);

    // 2. Payment preview auto-fills carried pyreals for maintenance.
    let preview = engine
        .preview(ApiPreviewRequest::HousingPayment {
            crystal: crystal_guid,
            purpose: HousingPaymentPurposeSpec::Maintenance,
            items: Vec::new(),
            operation: HousingPreviewOperationSpec::Fill { wcid: 273 },
        })
        .await
        .expect("housing-payment preview should succeed");
    let ApiPreviewResponse::HousingPayment {
        outcome:
            HousingPaymentPreviewView::Ready {
                items,
                quote,
                unavailable,
            },
    } = preview
    else {
        panic!("expected Ready housing payment preview");
    };
    assert_eq!(items, vec![pyreal_guid]);
    assert!(quote.complete);
    assert!(quote.contributes);
    assert!(unavailable.is_empty());

    // 3. Invalid payment (empty items) and invalid search type fail fast (400).
    let empty_pay = engine
        .execute(
            ApiCommand::Housing {
                action: HousingCommandSpec::Pay {
                    crystal: crystal_guid,
                    purpose: HousingPaymentPurposeSpec::Maintenance,
                    items: Vec::new(),
                },
            },
            WaitPolicy::default(),
        )
        .await
        .expect_err("empty maintenance pay should fail fast");
    assert_eq!(empty_pay.code, ApiErrorCode::InvalidRequest);

    let bad_search = engine
        .execute(
            ApiCommand::Housing {
                action: HousingCommandSpec::Search { house_type: 9 },
            },
            WaitPolicy::default(),
        )
        .await
        .expect_err("unsupported houseType should fail fast");
    assert_eq!(bad_search.code, ApiErrorCode::InvalidRequest);

    // 4. Settled housing search receives HouseAvailableHouses and returns HousingQuery.
    let msg_tx_search = msg_tx.clone();
    let search_server = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        let mut bytes = Vec::new();
        GameMessage::GameEvent(Box::new(GameEventMessage {
            target: player_guid,
            sequence: 10,
            event: GameEvent::AvailableHouses(Box::new(HouseAvailableHouses {
                house_type: 1,
                total_available: 2,
                locations: vec![0x0101_0001, 0x0102_0001],
            })),
        }))
        .pack(&mut bytes);
        let _ = msg_tx_search.send(bytes);
    });
    let search_resp = engine
        .execute(
            ApiCommand::Housing {
                action: HousingCommandSpec::Search { house_type: 1 },
            },
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(2_000),
            },
        )
        .await
        .expect("housing search should settle");
    search_server.await.unwrap();
    assert!(search_resp.settled);
    match search_resp.outcome {
        Some(CommandOutcome::HousingQuery(outcome)) => {
            assert!(outcome.succeeded);
            assert_eq!(outcome.error, None);
            let view = outcome.housing.expect("housing snapshot should populate");
            let results = view.search.results.expect("search results should populate");
            assert_eq!(results.house_type, 1);
            assert_eq!(results.total_available, 2);
            assert_eq!(results.areas, vec![Guid(0x0101_0001), Guid(0x0102_0001)]);
        }
        other => panic!("expected HousingQuery outcome, got {other:?}"),
    }

    // 5. Settled housing management (`add-guest`) settles as Requested; untrimmed name fails fast.
    let bad_guest = engine
        .execute(
            ApiCommand::Housing {
                action: HousingCommandSpec::Manage {
                    operation: HousingManagementActionSpec::AddGuest {
                        name: " Asheron ".into(),
                    },
                },
            },
            WaitPolicy::default(),
        )
        .await
        .expect_err("untrimmed guest name should fail fast");
    assert_eq!(bad_guest.code, ApiErrorCode::InvalidRequest);

    let manage_resp = engine
        .execute(
            ApiCommand::Housing {
                action: HousingCommandSpec::Manage {
                    operation: HousingManagementActionSpec::AddGuest {
                        name: "Asheron".into(),
                    },
                },
            },
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(2_000),
            },
        )
        .await
        .expect("housing manage add-guest should settle");
    assert!(manage_resp.settled);
    assert!(matches!(
        manage_resp.outcome,
        Some(CommandOutcome::HousingManagement(ref res))
            if matches!(res.outcome, HousingManagementOutcomeView::Requested)
    ));

    // 6. Settled housing query returns structured error on non-chat ErrorNotice while ignoring chat errors.
    let err_event_tx = fixture.event_tx.clone();
    let err_emitter = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        let _ = err_event_tx.send(ClientViewEvent::ChatError {
            message: "unrelated chat notice".into(),
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        let _ = err_event_tx.send(ClientViewEvent::WeenieError {
            error: holtburger_protocol::errors::WeenieError::YouHaveMovedTooFar,
            parameter: None,
        });
    });
    let err_resp = engine
        .execute(
            ApiCommand::Housing {
                action: HousingCommandSpec::Refresh,
            },
            WaitPolicy {
                until: WaitUntil::Settled,
                timeout_ms: Some(2_000),
            },
        )
        .await
        .expect("housing refresh error should settle cleanly");
    err_emitter.await.unwrap();
    assert!(err_resp.settled);
    match err_resp.outcome {
        Some(CommandOutcome::HousingQuery(outcome)) => {
            assert!(!outcome.succeeded);
            assert!(outcome.housing.is_none());
            assert!(
                outcome
                    .error
                    .as_deref()
                    .is_some_and(|msg| msg.to_ascii_lowercase().contains("moved too far")),
                "expected weenie error message, got {:?}",
                outcome.error
            );
        }
        other => panic!("expected failed HousingQuery outcome, got {other:?}"),
    }
}

#[tokio::test]
async fn versioning_schema_hash_etag_and_legacy_discovery_work() {
    let fixture = spawn_synthetic_client();
    let dir = tempdir().unwrap();
    let server = start_server(
        fixture.handle.clone(),
        LiveApiServerConfig {
            client_kind: "holtburger-3d",
            port: 0,
            discovery_dir: Some(dir.path().to_path_buf()),
            write_discovery: true,
            catalogs: None,
            ui: None,
            hud: None,
        },
    )
    .await
    .expect("server should start");

    let base_url = format!("http://{}", server.addr());
    let http = reqwest::Client::new();
    let expected_hash = holtburger_live_api::openapi_schema_hash();
    assert_eq!(expected_hash.len(), 16);
    assert_eq!(expected_hash, holtburger_live_api::openapi_schema_hash());

    // 1. GET /v1/info surfaces apiVersion, schemaHash, and new core capabilities.
    let info: holtburger_live_api::ApiInfo = http
        .get(format!("{base_url}/v1/info"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(info.api_version, holtburger_live_api::LIVE_API_VERSION);
    assert_eq!(info.schema_hash.as_deref(), Some(expected_hash));
    for cap in ["core.progression", "core.books", "core.housing"] {
        assert!(
            info.capabilities.iter().any(|c| c == cap),
            "expected capability {cap} in {:?}",
            info.capabilities
        );
    }

    // 2. GET / header surfaces API Version, Schema Hash, and version-hygiene guidance.
    let guide = http
        .get(format!("{base_url}/"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(guide.contains(holtburger_live_api::LIVE_API_VERSION));
    assert!(guide.contains(expected_hash));
    assert!(guide.contains("Version & cache hygiene"));

    // 3. GET /v1/openapi.json emits ETag and returns 304 Not Modified on matching If-None-Match.
    let spec_resp = http
        .get(format!("{base_url}/v1/openapi.json"))
        .send()
        .await
        .unwrap();
    assert_eq!(spec_resp.status(), StatusCode::OK);
    let expected_etag = format!("\"{expected_hash}\"");
    assert_eq!(
        spec_resp
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok()),
        Some(expected_etag.as_str())
    );
    let cached_resp = http
        .get(format!("{base_url}/v1/openapi.json"))
        .header(reqwest::header::IF_NONE_MATCH, expected_etag.as_str())
        .send()
        .await
        .unwrap();
    assert_eq!(cached_resp.status(), StatusCode::NOT_MODIFIED);

    // 4. DiscoveryRecord written to disk carries apiVersion and schemaHash, while legacy records
    // lacking those fields still deserialize cleanly.
    let pid_file = dir.path().join(format!("{}.json", std::process::id()));
    let written: holtburger_live_api::DiscoveryRecord =
        serde_json::from_slice(&std::fs::read(&pid_file).unwrap()).unwrap();
    assert_eq!(
        written.api_version.as_deref(),
        Some(holtburger_live_api::LIVE_API_VERSION)
    );
    assert_eq!(written.schema_hash.as_deref(), Some(expected_hash));

    let legacy_json = json!({
        "schemaVersion": 1,
        "pid": 1234,
        "client": "holtburger-cli",
        "baseUrl": "http://127.0.0.1:4242",
        "wsUrl": "ws://127.0.0.1:4242/v1/ws",
        "openApiUrl": "http://127.0.0.1:4242/v1/openapi.json",
        "world": null,
        "account": "legacy",
        "character": null,
        "lifecycle": "in-world",
        "startedAtMs": 1_700_000_000_000u64
    });
    let legacy: holtburger_live_api::DiscoveryRecord =
        serde_json::from_value(legacy_json).expect("legacy DiscoveryRecord must deserialize");
    assert_eq!(legacy.api_version, None);
    assert_eq!(legacy.schema_hash, None);

    drop(server);
}

#[tokio::test]
async fn set_selection_accepts_open_vendor_offers_and_rejects_unknown_guids() {
    use holtburger_world::vendor::{CoreVendorItem, VendorState};

    const VENDOR: Guid = Guid(0x8800_0010);
    const OFFER: Guid = Guid(0x8800_0011);
    const UNKNOWN: Guid = Guid(0x8800_0099);

    let fixture = spawn_synthetic_client_with(|client| {
        let player = client.world_mut().player.guid;
        client.seed_synthetic_player(player, "TestBot", WorldPosition::default());
        client.world_mut().vendor = Some(VendorState {
            vendor_guid: VENDOR,
            items: vec![CoreVendorItem {
                guid: OFFER,
                wcid: 689,
                ..Default::default()
            }],
            buy_multiplier: 1.0,
            sell_multiplier: 1.0,
            merchandise_item_types: ItemType::SPELL_COMPONENTS.bits(),
            value_limits: Default::default(),
            alternate_currency_wcid: 0,
            alternate_currency_amount: 0,
            alternate_currency_name: String::new(),
        });
    });

    let server = start_server(
        fixture.handle.clone(),
        LiveApiServerConfig {
            client_kind: "h3d",
            port: 0,
            catalogs: None,
            ui: Some(Arc::new(TestUiHook::default())),
            hud: None,
            discovery_dir: None,
            write_discovery: false,
        },
    )
    .await
    .unwrap();
    let http = reqwest::Client::new();
    let base = server.base_url();

    // Selecting an active vendor offer succeeds and updates GET /v1/selection.
    let select_res = http
        .post(format!("{base}/v1/command"))
        .json(&serde_json::json!({
            "command": { "kind": "set-selection", "guid": OFFER.0 }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(select_res.status(), StatusCode::OK);
    let selection: Value = http
        .get(format!("{base}/v1/selection"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(selection["guid"], OFFER.0);

    // An unknown GUID outside both world.entities and vendor.items still fails with 404.
    let missing_res = http
        .post(format!("{base}/v1/command"))
        .json(&serde_json::json!({
            "command": { "kind": "set-selection", "guid": UNKNOWN.0 }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(missing_res.status(), StatusCode::NOT_FOUND);
    let missing_body: Value = missing_res.json().await.unwrap();
    assert_eq!(missing_body["code"], "not_found");

    drop(server);
}

#[tokio::test]
async fn unknown_properties_custom_opcodes_and_chat_rules_round_trip() {
    let entity_guid = Guid(0x8000_7777);
    let fixture = spawn_synthetic_client_with(move |client| {
        let mut entity = Entity::new(
            entity_guid,
            "Paragon Relic".into(),
            WorldPosition::default(),
        );
        entity
            .properties
            .apply_raw_string(1, "Paragon Relic".into());
        entity.properties.apply_raw_int(99_101, 7);
        entity
            .properties
            .apply_raw_string(99_102, "Tier VII".into());
        client.world_mut().entities.insert(entity);
    });

    let hud = Arc::new(TestHudHook::default());
    let server = start_server(
        fixture.handle.clone(),
        LiveApiServerConfig {
            client_kind: "h3d",
            port: 0,
            catalogs: None,
            ui: Some(Arc::new(TestUiHook::default())),
            hud: Some(hud),
            discovery_dir: None,
            write_discovery: false,
        },
    )
    .await
    .unwrap();
    let http = reqwest::Client::new();
    let base = server.base_url();

    // 1. Unknown custom-server properties project under `properties.unknown`.
    let detail: Value = http
        .get(format!(
            "{base}/v1/entities/{}?properties=true",
            entity_guid.0
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail["properties"]["unknown"]["ints"]["99101"], 7);
    assert_eq!(
        detail["properties"]["unknown"]["strings"]["99102"],
        "Tier VII"
    );

    // 2. Incoming unknown custom opcodes emit on `custom_opcodes` with base64 payload.
    let before_seq = server.engine().event_log().latest_seq();
    let _ = fixture.event_tx.send(ClientViewEvent::CustomOpcode {
        kind: holtburger_core::IncomingCustomOpcodeKind::GameEvent,
        opcode: 0x00DE_AD01,
        payload: vec![0xDE, 0xAD, 0xBE, 0xEF],
    });
    let page = server
        .engine()
        .poll_events(
            before_seq,
            Some(&std::collections::HashSet::from([
                ApiEventTopic::CustomOpcodes,
            ])),
            16,
            250,
        )
        .await;
    assert_eq!(page.events.len(), 1);
    assert_eq!(
        page.events[0].event,
        ApiEvent::CustomOpcode {
            envelope: holtburger_live_api::IncomingCustomOpcodeEnvelope::GameEvent,
            opcode: 0x00DE_AD01,
            data_base64: "3q2+7w==".into(),
        }
    );

    // 3. Outgoing `send-custom-opcode` rejects known retail opcodes, invalid base64, and accepts unknown opcodes.
    let known_msg = http
        .post(format!("{base}/v1/command"))
        .json(&serde_json::json!({
            "command": {
                "kind": "send-custom-opcode",
                "envelope": "message",
                "opcode": holtburger_protocol::opcodes::GameOpcode::CharacterLogOff as u32,
                "dataBase64": ""
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(known_msg.status(), StatusCode::BAD_REQUEST);

    let known_action = http
        .post(format!("{base}/v1/command"))
        .json(&serde_json::json!({
            "command": {
                "kind": "send-custom-opcode",
                "envelope": "game-action",
                "opcode": holtburger_protocol::opcodes::GameActionOpcode::Talk as u32,
                "dataBase64": ""
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(known_action.status(), StatusCode::BAD_REQUEST);

    let bad_b64 = http
        .post(format!("{base}/v1/command"))
        .json(&serde_json::json!({
            "command": {
                "kind": "send-custom-opcode",
                "envelope": "game-action",
                "opcode": 0x00FA_CE01u32,
                "dataBase64": "%%%not-base64%%%"
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_b64.status(), StatusCode::BAD_REQUEST);

    let custom_ok = http
        .post(format!("{base}/v1/command"))
        .json(&serde_json::json!({
            "command": {
                "kind": "send-custom-opcode",
                "envelope": "game-action",
                "opcode": 0x00FA_CE01u32,
                "dataBase64": "AQID"
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(custom_ok.status(), StatusCode::OK);
    let custom_body: Value = custom_ok.json().await.unwrap();
    assert_eq!(custom_body["accepted"], true);

    // 4. Declarative chat rules upsert, readback via REST & ApiQuery, and namespace clear.
    let upsert_res = http
        .post(format!("{base}/v1/command"))
        .json(&serde_json::json!({
            "command": {
                "kind": "hud-upsert-chat-rules",
                "rules": [
                    {
                        "id": "myquests",
                        "namespace": "oracle",
                        "channels": ["Broadcast"],
                        "match": { "kind": "line", "pattern": "^[a-z0-9_]+ - \\d+ solves" },
                        "action": { "kind": "eat" },
                        "ttlMs": 3000
                    },
                    {
                        "id": "rare-style",
                        "namespace": "alerts",
                        "match": {
                            "kind": "block",
                            "startPattern": "^Your titles:",
                            "idleTimeoutMs": 500,
                            "maxLines": 100
                        },
                        "action": { "kind": "style", "prefix": "[Title]" }
                    }
                ]
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(upsert_res.status(), StatusCode::OK);

    let rules_view: Value = http
        .get(format!("{base}/v1/hud/chat-rules"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        rules_view["capacity"],
        holtburger_live_api::MAX_API_CHAT_RULES
    );
    assert_eq!(rules_view["rules"].as_array().unwrap().len(), 2);
    assert_eq!(rules_view["rules"][0]["channels"][0], "broadcast");

    let query_view = server.engine().query(ApiQuery::HudChatRules).await.unwrap();
    assert_eq!(query_view, rules_view);

    // Blank prefix on style action is rejected.
    let bad_rule = http
        .post(format!("{base}/v1/command"))
        .json(&serde_json::json!({
            "command": {
                "kind": "hud-upsert-chat-rules",
                "rules": [{
                    "id": "empty-style",
                    "match": { "kind": "line", "pattern": "foo" },
                    "action": { "kind": "style", "prefix": "   " }
                }]
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_rule.status(), StatusCode::BAD_REQUEST);

    // Invalid regex syntax fails loud with 400 and does not enter the mirror.
    let bad_regex = http
        .post(format!("{base}/v1/command"))
        .json(&serde_json::json!({
            "command": {
                "kind": "hud-upsert-chat-rules",
                "rules": [{
                    "id": "broken-regex",
                    "match": { "kind": "line", "pattern": "[unclosed" },
                    "action": { "kind": "eat" }
                }]
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_regex.status(), StatusCode::BAD_REQUEST);
    let after_bad_regex: Value = http
        .get(format!("{base}/v1/hud/chat-rules"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after_bad_regex["rules"].as_array().unwrap().len(), 2);

    // Clearing one namespace leaves other namespaces intact.
    let clear_oracle = http
        .post(format!("{base}/v1/command"))
        .json(&serde_json::json!({
            "command": { "kind": "hud-clear-chat-rules", "namespace": "oracle" }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(clear_oracle.status(), StatusCode::OK);
    let after_clear: Value = http
        .get(format!("{base}/v1/hud/chat-rules"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after_clear["rules"].as_array().unwrap().len(), 1);
    assert_eq!(after_clear["rules"][0]["id"], "rare-style");

    drop(server);
}

#[test]
fn openapi_snapshot_is_up_to_date() {
    let generated = holtburger_live_api::render_openapi_json();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("openapi.json");
    if std::env::var_os("UPDATE_LIVE_API_OPENAPI").is_some() {
        std::fs::write(&path, &generated).expect("write crates/holtburger-live-api/openapi.json");
        return;
    }
    let existing = std::fs::read_to_string(&path).unwrap_or_else(|err| {
        panic!(
            "missing {} ({err}); run `npm run generate:live-api-docs` to generate it",
            path.display()
        )
    });
    if existing != generated {
        let first_diff = existing
            .lines()
            .zip(generated.lines())
            .enumerate()
            .find(|(_, (a, b))| a != b)
            .map(|(idx, (a, b))| format!("line {}: existing={a:?}, generated={b:?}", idx + 1))
            .unwrap_or_else(|| {
                format!(
                    "line count differs: existing={}, generated={}",
                    existing.lines().count(),
                    generated.lines().count()
                )
            });
        panic!(
            "crates/holtburger-live-api/openapi.json is out of date ({first_diff}); run `npm run generate:live-api-docs`"
        );
    }
}

#[test]
fn commands_and_previews_reject_unknown_fields() {
    // Regression: `drive-pulse` previously silently dropped `"move"` and ran a no-op pulse.
    let bad_drive = serde_json::from_value::<ApiCommand>(json!({
        "kind": "drive-pulse",
        "move": "forward",
        "gait": "run",
        "durationMs": 1000
    }));
    assert!(
        bad_drive.is_err(),
        "unknown field `move` on drive-pulse must be rejected"
    );

    let good_drive = serde_json::from_value::<ApiCommand>(json!({
        "kind": "drive-pulse",
        "longitudinal": "forward",
        "gait": "run",
        "durationMs": 1000
    }));
    assert!(good_drive.is_ok(), "valid drive-pulse must deserialize");

    let bad_envelope = serde_json::from_value::<CommandRequest>(json!({
        "command": { "kind": "stop-movement" },
        "bogus": true
    }));
    assert!(
        bad_envelope.is_err(),
        "unknown field on CommandRequest envelope must be rejected"
    );

    let bad_inventory = serde_json::from_value::<ApiCommand>(json!({
        "kind": "inventory",
        "item": 1,
        "target": { "kind": "pickup", "typo": true }
    }));
    assert!(
        bad_inventory.is_err(),
        "unknown field on inventory target must be rejected"
    );

    let bad_preview = serde_json::from_value::<ApiPreviewRequest>(json!({
        "kind": "vendor",
        "vendor": 1,
        "typo": 123
    }));
    assert!(
        bad_preview.is_err(),
        "unknown field on preview request must be rejected"
    );

    let bad_waypoint = serde_json::from_value::<ApiCommand>(json!({
        "kind": "hud-set-waypoint",
        "waypoint": { "coords": "42.0N, 33.5E", "typo": true }
    }));
    assert!(
        bad_waypoint.is_err(),
        "unknown field on HudWaypointInput must be rejected"
    );

    let bad_housing_manage = serde_json::from_value::<ApiCommand>(json!({
        "kind": "housing",
        "action": {
            "kind": "manage",
            "operation": { "kind": "public-entry", "enabled": true, "typo": 1 }
        }
    }));
    assert!(
        bad_housing_manage.is_err(),
        "unknown field on HousingManagementActionSpec must be rejected"
    );

    let bad_ws_subscribe = serde_json::from_value::<holtburger_live_api::types::WsClientFrame>(
        json!({ "kind": "subscribe", "id": 1, "topic": ["chat"] }),
    );
    assert!(
        bad_ws_subscribe.is_err(),
        "unknown field `topic` (typo for `topics`) on WS subscribe must be rejected"
    );

    let bad_query = serde_json::from_value::<holtburger_live_api::types::ApiQuery>(json!({
        "kind": "content-spells",
        "typo": true
    }));
    assert!(
        bad_query.is_err(),
        "unknown field on ApiQuery::ContentSpells must be rejected"
    );

    // Documented pass-through contract: `HudLoadoutBinding` from `GET /v1/hud/bars` carries
    // display-only `slots` and `name` fields and must deserialize straight into `apply-equipment-set`.
    let loadout_binding = holtburger_live_api::HudLoadoutBinding {
        item: Some(Guid(0x8000_0123)),
        equip_mask: 0x0010_0000,
        slots: vec!["melee-weapon".into()],
        name: Some("Seasoned Explorer Greataxe".into()),
    };
    let apply_set = serde_json::from_value::<ApiCommand>(json!({
        "kind": "apply-equipment-set",
        "bindings": [loadout_binding]
    }));
    assert!(
        apply_set.is_ok(),
        "HudLoadoutBinding pass-through into apply-equipment-set must remain accepted: {apply_set:?}"
    );
}

#[tokio::test]
async fn content_skills_normalizes_arcane_lore_and_specialization_upgrade_costs() {
    use holtburger_dat::file_type::SkillTable;
    use holtburger_dat::file_type::skill_table::{SkillBase, SkillFormula};
    use holtburger_live_api::StaticReferenceCatalogs;
    use holtburger_world::stats::SkillType;

    let fixture = spawn_synthetic_client();
    let mut skills = SkillTable::default();
    let mk = |name: &str, trained_cost: i32, specialized_cost: i32| SkillBase {
        description: String::new(),
        _align1: (),
        name: name.into(),
        _align2: (),
        icon_id: 0,
        trained_cost,
        specialized_cost,
        category: 1,
        chargen_use: 1,
        min_level: 0,
        formula: SkillFormula {
            w: 0,
            x: 1,
            y: 0,
            z: 3,
            attr1: 5,
            attr2: 0,
        },
        upper_bound: 1.0,
        lower_bound: 0.0,
        learn_mod: 1.0,
    };
    skills
        .skill_base_hash
        .insert(SkillType::ArcaneLore as u32, mk("Arcane Lore", 4, 6));
    skills.skill_base_hash.insert(
        SkillType::TwoHandedCombat as u32,
        mk("Two Handed Combat", 8, 16),
    );
    let catalogs = StaticReferenceCatalogs {
        spells: Arc::default(),
        spell_components: Arc::default(),
        skills: Arc::new(skills),
        terrain: None,
    };
    let engine = LiveApiEngine::start(
        fixture.handle.clone(),
        LiveApiEngineConfig {
            client_kind: "h3d",
            catalogs: Some(catalogs),
            ui: None,
            hud: None,
        },
    );
    let list = engine.content_skills().expect("content_skills");
    let arcane = list
        .iter()
        .find(|s| s.id == SkillType::ArcaneLore as u32)
        .expect("ArcaneLore present");
    assert_eq!((arcane.trained_cost, arcane.specialized_cost), (0, 2));
    let two_handed = list
        .iter()
        .find(|s| s.id == SkillType::TwoHandedCombat as u32)
        .expect("TwoHandedCombat present");
    assert_eq!(
        (two_handed.trained_cost, two_handed.specialized_cost),
        (8, 8)
    );
}

#[tokio::test]
async fn info_advertises_movement_policy_and_matching_capability() {
    // Default synthetic runtime uses Navigation (TUI) movement policy.
    let mut nav_client = ClientRuntime::synthetic_in_world("tui_acct", Some("ACEmulator".into()));
    let nav_handle = nav_client.create_handle();
    let (nav_tx, nav_rx) = oneshot::channel();
    let nav_task = tokio::spawn(nav_client.run_synthetic(nav_rx));
    let nav_engine = LiveApiEngine::start(
        nav_handle,
        LiveApiEngineConfig {
            client_kind: "holtburger-cli",
            catalogs: None,
            ui: None,
            hud: None,
        },
    );
    let nav_info = nav_engine.info().await.expect("nav info");
    assert_eq!(
        nav_info.movement_policy,
        holtburger_live_api::MovementPolicyView::Navigation
    );
    assert!(nav_info.capabilities.contains(&"movement.noclip".into()));
    assert!(!nav_info.capabilities.contains(&"movement.physical".into()));
    let _ = nav_tx.send(());
    let _ = nav_task.await;

    // Physical (h3d) movement policy advertises movement.physical instead.
    let mut phys_client = ClientRuntime::synthetic_in_world("h3d_acct", Some("Coldeve".into()));
    phys_client.set_synthetic_movement_policy(holtburger_core::ClientMovementPolicy::Physical);
    let phys_handle = phys_client.create_handle();
    let (phys_tx, phys_rx) = oneshot::channel();
    let phys_task = tokio::spawn(phys_client.run_synthetic(phys_rx));
    let phys_engine = LiveApiEngine::start(
        phys_handle,
        LiveApiEngineConfig {
            client_kind: "holtburger-3d",
            catalogs: None,
            ui: None,
            hud: None,
        },
    );
    let phys_info = phys_engine.info().await.expect("phys info");
    assert_eq!(
        phys_info.movement_policy,
        holtburger_live_api::MovementPolicyView::Physical
    );
    assert!(phys_info.capabilities.contains(&"movement.physical".into()));
    assert!(!phys_info.capabilities.contains(&"movement.noclip".into()));
    let _ = phys_tx.send(());
    let _ = phys_task.await;
}
