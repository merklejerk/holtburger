//! Client-owned collision products and local-player body preparation.
//!
//! The client has one authoritative [`WorldState`](holtburger_world::WorldState), but static
//! collision is a content product that may take substantially longer to decode than a network
//! turn.  This module keeps those concerns separate: a coordinator stages a complete immutable
//! [`CollisionScene`](holtburger_world::CollisionScene) and validated authoritative-entity
//! physical definitions in independent jobs off the simulation clock. Static publication is
//! body-neutral; body completion is joined with live authoritative placement only on the
//! simulation thread.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use crate::client::movement_types::ClientMovementPolicy;
use crate::client::navigation_body::{NavigationBodyFacts, NavigationBodySource};
use crate::{
    SimulationSceneBatchCompletion, SimulationSceneInterest, SimulationSceneOwnerOutcome,
    SimulationSceneOwnerRequest, SimulationSceneRequest, SimulationSceneResidency,
    SimulationSceneSnapshot,
};
use anyhow::{Context, Result, anyhow};
use holtburger_common::Guid;
use holtburger_common::position::WorldPosition;
use holtburger_common::properties::{
    PropertyDataId, PropertyFloat, WorldObjectPropertyAccessors as _,
};
use holtburger_content::{
    ContentRepository, LandblockCollisionAsset, LandblockSceneClass, SceneContentSource,
};
use holtburger_world::{
    DynamicPhysicalBodyConfiguration, DynamicPhysicalBodyDefinition, EffectiveEntityPhysicsState,
    EntityAppearance, EntityCollisionParticipation, EntityIntegrationEligibility,
    LocalIntegrationDemand, LocalPhysicalDemand, LocalTargetDemand, PhysicalCollisionFilter,
    SpatialBodyId, WorldEvent, WorldState,
};
use thiserror::Error;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

/// One landblock of collision coverage on either side of the authoritative owner.
pub const CLIENT_COLLISION_OWNER_RADIUS: i8 = 1;

/// Keep acquired collision owners for one extra landblock beyond the nominal radius.
const CLIENT_COLLISION_EXIT_MARGIN: i8 = 1;

/// Exact authoritative player identity used to guard asynchronous completion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientPlayerIdentity {
    /// Server-assigned local-player object identity.
    pub guid: Guid,
    /// Server instance sequence guarding reuse of the object identity.
    pub instance_sequence: u16,
}

/// Reusable entity facts captured before content preparation leaves the simulation thread.
#[derive(Debug, Clone, PartialEq)]
pub struct ClientEntityBodyFacts {
    /// Gameplay character identity used by physical preparation, never inferred from animation.
    pub is_contact_character: bool,
    /// Server-assigned entity identity.
    pub guid: Guid,
    /// Server instance sequence captured with the definition facts.
    pub instance_sequence: u16,
    /// Weenie class identity used for content preparation.
    pub wcid: u32,
    /// Lossless appearance facts needed by dynamic definition preparation.
    pub appearance: EntityAppearance,
    /// Effective semantic physics flags consumed when deriving local physical demand.
    pub physics: EffectiveEntityPhysicsState,
    /// Setup resource defining physical geometry.
    pub setup_did: u32,
    /// Motion source captured for collision-track preparation and completion currentness.
    pub motion_table_did: Option<u32>,
    /// Current world-owned scale joined only when the prepared unit body is installed.
    pub object_scale: f32,
    /// Requested setup pose retained as a geometry-preparation input.
    pub placement_frame: u32,
    /// Optional authored surface friction.
    pub friction: Option<f32>,
    /// Optional authored elasticity.
    pub elasticity: Option<f32>,
}

impl ClientEntityBodyFacts {
    /// Exact completion equality intentionally ignores live pose and kinematics.
    ///
    /// Physics remains part of completion currentness even though a compatible state-only change
    /// can rebuild configuration from already prepared content without restarting a DAT job.
    fn definition_eq(&self, other: &Self) -> bool {
        self.preparation_eq(other) && self.physics == other.physics
    }

    /// Equality of content-backed facts, excluding live semantic physics state.
    fn preparation_eq(&self, other: &Self) -> bool {
        self.is_contact_character == other.is_contact_character
            && self.guid == other.guid
            && self.instance_sequence == other.instance_sequence
            && self.wcid == other.wcid
            && self.appearance == other.appearance
            && self.setup_did == other.setup_did
            && self.placement_frame == other.placement_frame
            && self.motion_table_did == other.motion_table_did
            && option_f32_eq(self.friction, other.friction)
            && option_f32_eq(self.elasticity, other.elasticity)
    }
}

pub(in crate::client) fn option_f32_eq(left: Option<f32>, right: Option<f32>) -> bool {
    left.map(f32::to_bits) == right.map(f32::to_bits)
}

/// Rejections reached before an entity can request content-backed body preparation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ClientEntityBodyFactsError {
    #[error("entity is not hydrated")]
    MissingEntity,
    #[error("entity has no WCID")]
    MissingWcid,
    #[error("entity has no setup DID")]
    MissingSetup,
}

/// Extracts complete body-preparation facts from one authoritative entity.
pub fn client_entity_body_facts(
    world: &WorldState,
    guid: Guid,
) -> std::result::Result<ClientEntityBodyFacts, ClientEntityBodyFactsError> {
    let entity = world
        .entities
        .get(guid)
        .ok_or(ClientEntityBodyFactsError::MissingEntity)?;
    let wcid = entity.wcid.ok_or(ClientEntityBodyFactsError::MissingWcid)?;
    let setup_did = entity
        .properties
        .get_data_prop(PropertyDataId::Setup)
        .map(|did| did.0)
        .ok_or(ClientEntityBodyFactsError::MissingSetup)?;

    Ok(ClientEntityBodyFacts {
        is_contact_character: is_contact_character(world.player.guid, entity),
        guid: entity.guid,
        instance_sequence: entity.instance_sequence(),
        wcid,
        appearance: entity.appearance.clone(),
        physics: entity.physics.effective(),
        setup_did,
        motion_table_did: world.effective_motion_table_id_for_guid(guid),
        object_scale: entity.scale.effective(),
        placement_frame: entity.placement_frame,
        friction: property_f32(&entity.properties, PropertyFloat::Friction),
        elasticity: property_f32(&entity.properties, PropertyFloat::Elasticity),
    })
}

/// Authoritative character classification shared by full bodies and reduced envelopes.
pub(in crate::client) fn is_contact_character(
    player: Guid,
    entity: &holtburger_world::entity::Entity,
) -> bool {
    entity.guid == player
        || entity
            .flags
            .contains(holtburger_common::properties::ObjectDescriptionFlag::PLAYER)
        || (!entity.flags.intersects(
            holtburger_common::properties::ObjectDescriptionFlag::DOOR
                | holtburger_common::properties::ObjectDescriptionFlag::CORPSE
                | holtburger_common::properties::ObjectDescriptionFlag::VENDOR,
        ) && entity
            .properties
            .get_int_prop(holtburger_common::properties::PropertyInt::ItemType)
            .is_some_and(|bits| {
                holtburger_common::properties::ItemType::from_bits_retain(bits as u32)
                    .contains(holtburger_common::properties::ItemType::CREATURE)
            }))
}

/// Extracts body facts for the selected player without duplicating entity hydration rules.
pub fn client_player_body_facts(
    world: &WorldState,
) -> std::result::Result<ClientEntityBodyFacts, ClientEntityBodyFactsError> {
    client_entity_body_facts(world, world.player.guid)
}

pub(in crate::client) fn property_f32(
    properties: &holtburger_common::properties::WorldObjectProperties,
    property: PropertyFloat,
) -> Option<f32> {
    properties
        .get_float_prop(property)
        .map(|value| value as f32)
}

/// Injectable body preparation; independent of the environment scene provider.
pub trait ClientBodySource: Send + Sync + 'static {
    /// Prepares one complete physical definition from captured entity facts.
    fn prepare_body(&self, facts: ClientEntityBodyFacts) -> Result<DynamicPhysicalBodyDefinition>;
}

/// Production source over the shared content service and repository.
#[derive(Clone)]
pub struct ContentClientPhysicsSource {
    service: Arc<crate::ContentAssetService>,
    content: Arc<ContentRepository>,
}

impl ContentClientPhysicsSource {
    pub fn new(service: Arc<crate::ContentAssetService>, content: Arc<ContentRepository>) -> Self {
        Self { service, content }
    }
}

impl SceneContentSource for ContentClientPhysicsSource {
    fn load_scene_class(&self, owner: u32) -> Result<Option<LandblockSceneClass>> {
        Ok(self
            .service
            .load_landblock(owner)?
            .map(|asset| asset.scene_class))
    }

    fn load_collision(&self, landblock_id: u32) -> Result<Option<LandblockCollisionAsset>> {
        self.service.load_collision(landblock_id)
    }
}

impl ClientBodySource for ContentClientPhysicsSource {
    fn prepare_body(&self, facts: ClientEntityBodyFacts) -> Result<DynamicPhysicalBodyDefinition> {
        crate::prepare_dynamic_entity_physical_definition(
            crate::DynamicEntityPhysicalPreparationInput {
                is_contact_character: facts.is_contact_character,
                wcid: facts.wcid,
                setup_did: facts.setup_did,
                motion_table_did: facts.motion_table_did,
                appearance: facts.appearance,
                placement_frame: facts.placement_frame,
                friction: facts.friction,
                elasticity: facts.elasticity,
                physics: facts.physics,
            },
            &self.content,
            self.service.decode_cache(),
        )
        .context("could not prepare dynamic-entity collision geometry")
    }
}

/// Readiness of local-player physical-definition preparation, independent from static residency.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientBodyReadiness {
    Waiting,
    Preparing {
        player: ClientPlayerIdentity,
        request: u64,
    },
    Ready {
        player: ClientPlayerIdentity,
    },
    Unavailable {
        player: ClientPlayerIdentity,
        cause: String,
    },
}

/// Geographic scene demand needs identity and placement, not model-preparation facts.
#[derive(Clone)]
struct ClientSceneTarget {
    player: ClientPlayerIdentity,
    position: WorldPosition,
}

#[derive(Clone)]
struct ClientBodyTarget {
    player: ClientPlayerIdentity,
    facts: ClientEntityBodyFacts,
    demand: LocalPhysicalDemand,
}

/// Immutable remote-body demand guarded by server identity and complete definition facts.
#[derive(Debug, Clone, PartialEq)]
struct ClientPhysicalRemoteBodyTarget {
    body_id: SpatialBodyId,
    facts: ClientEntityBodyFacts,
    demand: LocalPhysicalDemand,
}

/// A captured operation keeps each source paired with exactly the facts it accepts.
#[derive(Clone)]
enum ClientRemoteBodyPreparation {
    Physical {
        facts: ClientEntityBodyFacts,
        source: Arc<dyn ClientBodySource>,
    },
    Navigation {
        facts: NavigationBodyFacts,
        source: Arc<NavigationBodySource>,
    },
}

impl ClientRemoteBodyPreparation {
    fn definition_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Physical { facts: a, .. }, Self::Physical { facts: b, .. }) => {
                a.definition_eq(b)
            }
            (Self::Navigation { facts: a, .. }, Self::Navigation { facts: b, .. }) => {
                a.definition_eq(b)
            }
            _ => false,
        }
    }

    fn preparation_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Physical { facts: a, .. }, Self::Physical { facts: b, .. }) => {
                a.preparation_eq(b)
            }
            // Reduced definitions have no animation/script targets to reconfigure. Rebuild the
            // small envelope on state changes instead of invoking full-target reconfiguration.
            (Self::Navigation { facts: a, .. }, Self::Navigation { facts: b, .. }) => {
                a.definition_eq(b)
            }
            _ => false,
        }
    }

    fn object_scale(&self) -> f32 {
        match self {
            Self::Physical { facts, .. } => facts.object_scale,
            Self::Navigation { facts, .. } => facts.object_scale,
        }
    }

    fn physics(&self) -> EffectiveEntityPhysicsState {
        match self {
            Self::Physical { facts, .. } => facts.physics,
            Self::Navigation { facts, .. } => facts.physics,
        }
    }

    fn prepare(self) -> Result<DynamicPhysicalBodyDefinition> {
        match self {
            Self::Physical { facts, source } => source.prepare_body(facts),
            Self::Navigation { facts, source } => source.prepare_body(facts),
        }
    }
}

#[derive(Clone)]
struct ClientRemoteBodyTarget {
    body_id: SpatialBodyId,
    preparation: ClientRemoteBodyPreparation,
    demand: LocalPhysicalDemand,
}

/// Frontend-selected scene and body sources travel together through client construction.
#[derive(Clone)]
pub(in crate::client) struct ClientSpatialSources {
    /// Environment geometry, independent of entity movement policy.
    pub scenes: Arc<dyn SceneContentSource>,
    /// Local movement and remote body preparation behavior.
    pub bodies: ClientBodyPolicy,
}

/// Explicit body behavior; archive representation never selects movement behavior.
#[derive(Clone)]
pub(in crate::client) enum ClientBodyPolicy {
    Physical(Arc<dyn ClientBodySource>),
    Navigation(Arc<NavigationBodySource>),
}

impl ClientBodyPolicy {
    pub(crate) fn movement_policy(&self) -> ClientMovementPolicy {
        match self {
            Self::Physical(_) => ClientMovementPolicy::Physical,
            Self::Navigation(_) => ClientMovementPolicy::Navigation,
        }
    }

    fn local_source(&self) -> Arc<dyn ClientBodySource> {
        match self {
            Self::Physical(source) => Arc::clone(source),
            Self::Navigation(source) => Arc::clone(source) as Arc<dyn ClientBodySource>,
        }
    }

    fn remote_target(&self, world: &WorldState, guid: Guid) -> Option<ClientRemoteBodyTarget> {
        match self {
            Self::Physical(source) => {
                client_remote_body_target(world, guid).map(|target| ClientRemoteBodyTarget {
                    body_id: target.body_id,
                    demand: target.demand,
                    preparation: ClientRemoteBodyPreparation::Physical {
                        facts: target.facts,
                        source: Arc::clone(source),
                    },
                })
            }
            Self::Navigation(source) => {
                NavigationBodyFacts::capture(world, guid).map(|facts| ClientRemoteBodyTarget {
                    body_id: SpatialBodyId::Entity(guid),
                    demand: facts.demand(),
                    preparation: ClientRemoteBodyPreparation::Navigation {
                        facts,
                        source: Arc::clone(source),
                    },
                })
            }
        }
    }

    fn remote_filter(&self) -> PhysicalCollisionFilter {
        PhysicalCollisionFilter::ALL.with_exclusion(
            holtburger_world::PhysicalCollisionExclusions::ENTITY_RESPONSE,
            self.movement_policy() == ClientMovementPolicy::Navigation,
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClientRemoteBodyStatus {
    Pending,
    Preparing,
    Prepared,
    Unavailable,
}

/// One remote body's definition demand and mutually exclusive preparation state.
struct ClientRemoteBodyDemand {
    preparation: ClientRemoteBodyPreparation,
    demand: LocalPhysicalDemand,
    status: ClientRemoteBodyStatus,
}

/// Classification of the current authored owner; source lifetime is the coordinator lifetime.
struct ClientSceneContext {
    /// Authored owner, independent of the player's coordinates within its cells.
    owner: Guid,
    /// Classification outcome used to choose demand and report activation failures.
    state: ClientSceneContextState,
}

/// Pending and terminal classification outcomes cannot silently become outdoor demand.
enum ClientSceneContextState {
    Pending,
    Ready(LandblockSceneClass),
    Failed(String),
}

/// Owner-scoped content result returned through the existing scene worker channel.
struct ClientSceneContextCompletion {
    /// Retires a result after replacement or interruption of scene work.
    generation: u64,
    /// The content owner whose classification was requested.
    owner: Guid,
    /// Successful content fact or terminal diagnostic; no outdoor fallback.
    result: Result<LandblockSceneClass, String>,
}

struct ClientSceneCompletion {
    generation: u64,
    batch: SimulationSceneBatchCompletion,
}

struct ClientBodyCompletion {
    generation: u64,
    request: u64,
    target: ClientBodyTarget,
    result: std::result::Result<DynamicPhysicalBodyDefinition, String>,
}

struct ClientRemoteBodyCompletion {
    generation: u64,
    targets: Vec<(
        ClientRemoteBodyTarget,
        std::result::Result<DynamicPhysicalBodyDefinition, String>,
    )>,
}

enum ClientSpatialCompletion {
    Context(ClientSceneContextCompletion),
    Scene(ClientSceneCompletion),
    Body(Box<ClientBodyCompletion>),
    RemoteBodies(ClientRemoteBodyCompletion),
}

/// Core-owned coordinator shared by desktop and TUI client compositions.
pub struct ClientCollisionCoordinator {
    bodies: ClientBodyPolicy,
    /// Geometry fidelity is selected independently of local/remote body behavior.
    scenes: Arc<dyn SceneContentSource>,
    completion_tx: UnboundedSender<ClientSpatialCompletion>,
    completion_rx: UnboundedReceiver<ClientSpatialCompletion>,
    scene_worker: Option<tokio::task::JoinHandle<()>>,
    /// Resolved before requesting any collision owner set.
    scene_context: Option<ClientSceneContext>,
    body_worker: Option<tokio::task::JoinHandle<()>>,
    remote_body_worker: Option<tokio::task::JoinHandle<()>>,
    residency: SimulationSceneResidency,
    body_target: Option<ClientBodyTarget>,
    body_readiness: ClientBodyReadiness,
    next_body_request: u64,
    body_generation: u64,
    remote_body_generation: u64,
    remote_bodies: BTreeMap<SpatialBodyId, ClientRemoteBodyDemand>,
    remote_bodies_may_have_pending: bool,
    remote_observation_cursor: Option<holtburger_world::WorldObservationCursor>,
    scene_generation: u64,
    /// Character-scoped local override, retained across body rebuilds and teleports.
    entity_response_override: Option<Guid>,
}

impl ClientCollisionCoordinator {
    pub fn new<S: ClientBodySource + SceneContentSource>(source: Arc<S>) -> Self {
        Self::with_policy(source.clone(), ClientBodyPolicy::Physical(source))
    }

    pub(in crate::client) fn with_policy(
        scenes: Arc<dyn SceneContentSource>,
        bodies: ClientBodyPolicy,
    ) -> Self {
        let (completion_tx, completion_rx) = mpsc::unbounded_channel();
        Self {
            bodies,
            scenes,
            completion_tx,
            completion_rx,
            scene_worker: None,
            scene_context: None,
            body_worker: None,
            remote_body_worker: None,
            residency: SimulationSceneResidency::default(),
            body_target: None,
            body_readiness: ClientBodyReadiness::Waiting,
            next_body_request: 0,
            body_generation: 0,
            remote_body_generation: 0,
            remote_bodies: BTreeMap::new(),
            remote_bodies_may_have_pending: false,
            remote_observation_cursor: None,
            scene_generation: 0,
            entity_response_override: None,
        }
    }

    pub fn from_content(
        service: Arc<crate::ContentAssetService>,
        content: Arc<ContentRepository>,
    ) -> Self {
        Self::new(Arc::new(ContentClientPhysicsSource::new(service, content)))
    }

    pub fn body_readiness(&self) -> ClientBodyReadiness {
        self.body_readiness.clone()
    }

    /// Whether the current character has opted out of entity obstruction locally.
    pub(in crate::client) fn entity_collision_disabled(&self) -> bool {
        self.entity_response_override.is_some()
    }

    /// Whether physical dynamic-entity obstruction is currently active for local movement.
    pub(in crate::client) fn entity_collision_enabled(&self) -> bool {
        matches!(self.bodies, ClientBodyPolicy::Physical(_)) && !self.entity_collision_disabled()
    }

    /// Retains character policy across body preparation gaps, applying it immediately when possible.
    /// A request overtaken by character teardown acknowledges the already accepted state.
    pub(in crate::client) fn set_entity_collision_disabled(
        &mut self,
        world: &mut WorldState,
        disabled: bool,
    ) -> bool {
        if matches!(self.bodies, ClientBodyPolicy::Navigation(_)) {
            return true;
        }
        if world.player_entity().is_none() {
            return self.entity_collision_disabled();
        }
        let player = world.player.guid;
        self.entity_response_override = disabled.then_some(player);
        // An absent physical body is still preparing; installation consumes the retained override.
        world.scene.set_physical_collision_exclusion(
            SpatialBodyId::LocalPlayer(player),
            holtburger_world::PhysicalCollisionExclusions::ENTITY_RESPONSE,
            disabled,
        );
        disabled
    }

    fn player_collision_filter(&self, player: ClientPlayerIdentity) -> PhysicalCollisionFilter {
        let exclude_entities = matches!(self.bodies, ClientBodyPolicy::Navigation(_))
            || self.entity_response_override == Some(player.guid);
        PhysicalCollisionFilter::ALL.with_exclusion(
            holtburger_world::PhysicalCollisionExclusions::ENTITY_RESPONSE,
            exclude_entities,
        )
    }

    pub fn snapshot(&self) -> Arc<SimulationSceneSnapshot> {
        self.residency.snapshot()
    }

    /// Distinguishes unfinished player preparation from a definitive failure for this identity.
    pub(in crate::client) fn activation_body_ready(
        &self,
        player: ClientPlayerIdentity,
    ) -> Result<bool> {
        match &self.body_readiness {
            ClientBodyReadiness::Ready { player: prepared } => Ok(*prepared == player),
            ClientBodyReadiness::Unavailable {
                player: failed,
                cause,
            } if *failed == player => {
                anyhow::bail!(
                    "Player {:#010X} body preparation failed: {cause}",
                    player.guid.0
                )
            }
            ClientBodyReadiness::Waiting
            | ClientBodyReadiness::Preparing { .. }
            | ClientBodyReadiness::Unavailable { .. } => Ok(false),
        }
    }

    /// Checks exact destination coverage; pending content must never become a terminal failure.
    pub(in crate::client) fn destination_scene_ready(&self, residency: Guid) -> Result<bool> {
        if let Some(context) = &self.scene_context {
            let owner = Guid((residency.0 & 0xffff_0000) | 0xffff);
            if context.owner != owner {
                return Ok(false);
            }
            match &context.state {
                ClientSceneContextState::Pending => return Ok(false),
                ClientSceneContextState::Failed(cause) => anyhow::bail!(
                    "Destination {:#010X} collision classification failed: {cause}",
                    residency.0
                ),
                ClientSceneContextState::Ready(_) => {}
            }
        }
        let snapshot = self.residency.snapshot();
        let ready = if residency_is_indoors(residency) {
            snapshot.scene.contains_env_cell(residency)
        } else {
            snapshot.scene.contains_landblock(residency)
        };
        if ready {
            return Ok(true);
        }
        let owner = Guid((residency.0 & 0xffff_0000) | 0xffff);
        match self.residency.availability().get(&owner) {
            Some(crate::SimulationSceneOwnerAvailability::Absent) => {
                anyhow::bail!(
                    "Destination {:#010X} collision owner {:#010X} is absent from content",
                    residency.0,
                    owner.0
                )
            }
            Some(crate::SimulationSceneOwnerAvailability::Failed { cause }) => {
                anyhow::bail!(
                    "Destination {:#010X} collision loading failed: {cause}",
                    residency.0
                )
            }
            Some(crate::SimulationSceneOwnerAvailability::Resident { .. }) => {
                anyhow::bail!(
                    "Loaded collision owner {:#010X} does not contain destination {:#010X}",
                    owner.0,
                    residency.0
                )
            }
            Some(crate::SimulationSceneOwnerAvailability::Pending { .. }) | None => Ok(false),
        }
    }

    /// Reduced local activation requires resident collision coverage independently of physical
    /// model readiness. Server-authoritative teleport coordinates (for example admin `@teleloc`
    /// destinations or portals whose feet sit on a cell boundary) may lie slightly outside a
    /// resident cell's convex hull; once the owning cell/landblock is loaded, accept the pose
    /// with a warning rather than terminating the session so `NavigationProgress` can recover on
    /// subsequent movement.
    pub(in crate::client) fn activation_point_ready(&self, pose: WorldPosition) -> Result<bool> {
        match self.snapshot().scene.point_placement(pose)? {
            holtburger_world::PointPlacement::Unique(_)
            | holtburger_world::PointPlacement::Overlapping { .. } => Ok(true),
            holtburger_world::PointPlacement::Outside => {
                log::warn!(
                    "navigation activation destination {:#010X} ({:?}) lies outside resident cell volumes; accepting server-authoritative pose",
                    pose.landblock_id.0,
                    pose.coords,
                );
                Ok(true)
            }
            holtburger_world::PointPlacement::Unavailable { owner } => {
                self.unavailable_activation_owner(owner)
            }
        }
    }

    /// Resolve the prepared body without advancing simulation while portal space is active.
    pub(in crate::client) fn activation_placement_ready(
        &self,
        world: &mut WorldState,
        body_id: SpatialBodyId,
    ) -> Result<bool> {
        match world
            .scene
            .settle_dynamic_body_placement(body_id, &self.snapshot().scene)
        {
            Ok(()) => Ok(true),
            Err(error) => {
                if let Some(holtburger_world::CollisionQueryError::UnavailableOwner { owner }) =
                    error.downcast_ref::<holtburger_world::CollisionQueryError>()
                {
                    return self.unavailable_activation_owner(Guid(*owner));
                }
                if error
                    .downcast_ref::<holtburger_world::ArrivalPlacementUnresolvedError>()
                    .is_some()
                {
                    // `settle_arrival_destination` already logged the rejection warning for
                    // `LocalPlayer`; accept the server-authoritative pose so an invalid server
                    // teleport cannot tear down the session and loop relogs.
                    log::debug!(
                        "accepting unsettled server-authoritative arrival pose for {body_id:?}"
                    );
                    return Ok(true);
                }
                Err(error)
            }
        }
    }

    /// Loading may converge; absent, failed, or contradictory resident coverage cannot.
    fn unavailable_activation_owner(&self, owner: Guid) -> Result<bool> {
        match self.residency.availability().get(&owner) {
            Some(crate::SimulationSceneOwnerAvailability::Absent) => anyhow::bail!(
                "Activation collision owner {:#010X} is absent from content",
                owner.0
            ),
            Some(crate::SimulationSceneOwnerAvailability::Failed { cause }) => anyhow::bail!(
                "Activation collision owner {:#010X} loading failed: {cause}",
                owner.0
            ),
            Some(crate::SimulationSceneOwnerAvailability::Resident { .. }) => anyhow::bail!(
                "Activation scene lost resident collision owner {:#010X}",
                owner.0
            ),
            Some(crate::SimulationSceneOwnerAvailability::Pending { .. }) | None => Ok(false),
        }
    }

    /// Independently refreshes scene interest and immutable authoritative-body definition demand.
    pub fn observe(&mut self, world: &mut WorldState) -> Vec<WorldEvent> {
        let mut events = self.observe_remote_bodies(world);
        let Some(target) = Self::scene_target_from_world(world) else {
            self.clear();
            return events;
        };
        if self
            .entity_response_override
            .is_some_and(|player| player != target.player.guid)
        {
            self.entity_response_override = None;
        }
        self.observe_scene_context(target.position);
        let source = self.bodies.local_source();
        let Some(body_target) = self.body_target_from_world(world) else {
            self.retire_local_body_preparation();
            remove_local_player_physical_body(world, target.player, &mut events);
            return events;
        };
        let same_body = self.body_target.as_ref().is_some_and(|current| {
            current.player == body_target.player
                && current.facts.definition_eq(&body_target.facts)
                && current.demand == body_target.demand
        });
        if !same_body {
            let can_reuse = self.body_target.as_ref().is_some_and(|current| {
                current.player == body_target.player
                    && current.facts.preparation_eq(&body_target.facts)
            });
            if can_reuse && reconfigure_local_player_body(world, &body_target, &mut events) {
                self.body_worker.take().inspect(|worker| worker.abort());
                self.body_generation = self.body_generation.saturating_add(1);
                self.body_readiness = ClientBodyReadiness::Ready {
                    player: body_target.player,
                };
                self.body_target = Some(body_target);
            } else {
                remove_local_player_physical_body(world, body_target.player, &mut events);
                self.start_body_loading(body_target, source);
            }
        }
        events
    }

    /// Drains content preparation at the replay publication boundary, including successor jobs.
    /// Live execution retains nonblocking polling; only time awaiting workers is excluded from
    /// fixture work totals. Publication still uses the normal revision and identity checks.
    #[cfg(feature = "runtime-fixture")]
    pub(in crate::client) async fn poll_fixture_content(
        &mut self,
        world: &mut WorldState,
        now: Instant,
        waited: &mut std::time::Duration,
    ) -> Result<Vec<WorldEvent>> {
        let mut events = Vec::new();
        loop {
            let workers = [
                self.scene_worker.take(),
                self.body_worker.take(),
                self.remote_body_worker.take(),
            ];
            for worker in workers.into_iter().flatten() {
                let begin = Instant::now();
                let result = worker.await;
                *waited += begin.elapsed();
                result.context("Fixture collision content worker failed")?;
            }
            events.extend(self.poll(world, now));
            // Publishing scene classification can start the scene's collision loading job.
            if self.scene_worker.is_none()
                && self.body_worker.is_none()
                && self.remote_body_worker.is_none()
            {
                return Ok(events);
            }
        }
    }

    /// Publishes only scene and body completions that still name their exact current revisions.
    pub fn poll(&mut self, world: &mut WorldState, _now: Instant) -> Vec<WorldEvent> {
        let mut events = Vec::new();
        let mut stranded_remote_bodies = Vec::new();
        while let Ok(completion) = self.completion_rx.try_recv() {
            match completion {
                ClientSpatialCompletion::Context(completion) => {
                    if completion.generation != self.scene_generation
                        || Self::scene_target_from_world(world).is_none_or(|target| {
                            Guid((target.position.landblock_id.0 & 0xffff_0000) | 0xffff)
                                != completion.owner
                        })
                    {
                        continue;
                    }
                    self.scene_worker = None;
                    self.scene_context = Some(ClientSceneContext {
                        owner: completion.owner,
                        state: match completion.result {
                            Ok(class) => ClientSceneContextState::Ready(class),
                            Err(cause) => ClientSceneContextState::Failed(cause),
                        },
                    });
                    if let Some(target) = Self::scene_target_from_world(world) {
                        self.observe_scene_context(target.position);
                    }
                }
                ClientSpatialCompletion::Scene(completion) => {
                    if completion.generation != self.scene_generation {
                        continue;
                    }
                    self.scene_worker = None;
                    self.residency
                        .publish(completion.batch)
                        .expect("client scene loader produced an invalid complete batch");
                }
                ClientSpatialCompletion::Body(completion) => {
                    if completion.generation != self.body_generation
                        || !matches!(
                            self.body_readiness,
                            ClientBodyReadiness::Preparing { request, .. }
                                if request == completion.request
                        )
                        || self.body_target.as_ref().is_none_or(|target| {
                            target.player != completion.target.player
                                || !target.facts.definition_eq(&completion.target.facts)
                                || target.demand != completion.target.demand
                        })
                    {
                        continue;
                    }
                    self.body_worker = None;
                    let Some(current) = self.body_target_from_world(world) else {
                        self.body_target = None;
                        self.body_readiness = ClientBodyReadiness::Waiting;
                        continue;
                    };
                    if current.player != completion.target.player
                        || !current.facts.definition_eq(&completion.target.facts)
                        || current.demand != completion.target.demand
                    {
                        self.body_target = None;
                        self.body_readiness = ClientBodyReadiness::Waiting;
                        continue;
                    }
                    let body_id = SpatialBodyId::LocalPlayer(completion.target.player.guid);
                    let configuration = match completion.result.and_then(|physical| {
                        prepare_initial_configuration(
                            world,
                            current.player.guid,
                            physical,
                            completion.target.demand,
                            current.facts.object_scale,
                        )
                    }) {
                        Ok(physical) => physical,
                        Err(cause) => {
                            self.body_readiness = ClientBodyReadiness::Unavailable {
                                player: completion.target.player,
                                cause,
                            };
                            continue;
                        }
                    };
                    let Some(body) = world.scene.body(body_id) else {
                        self.body_readiness = ClientBodyReadiness::Waiting;
                        self.body_target = None;
                        continue;
                    };
                    if body.authoritative_pose().is_none() {
                        self.body_readiness = ClientBodyReadiness::Waiting;
                        continue;
                    }
                    // Physical membership and the projected pose form one atomic spatial fact.
                    // Authoritative entity position may already name a portal destination while
                    // the runtime body still holds its pre-transition pose.
                    let live_residency = body.pose.landblock_id;
                    let initial_cell =
                        residency_is_indoors(live_residency).then_some(live_residency);
                    let Some(_outcome) = world.scene.set_dynamic_physical_body(
                        body_id,
                        Some(configuration),
                        self.player_collision_filter(completion.target.player),
                        initial_cell,
                    ) else {
                        self.body_readiness = ClientBodyReadiness::Waiting;
                        self.body_target = None;
                        continue;
                    };
                    world.synchronize_entity_contact_status(completion.target.player.guid);
                    self.body_readiness = ClientBodyReadiness::Ready {
                        player: completion.target.player,
                    };
                    events.push(WorldEvent::RuntimeBodyChanged { body_id });
                }
                ClientSpatialCompletion::RemoteBodies(completion) => {
                    if completion.generation != self.remote_body_generation {
                        continue;
                    }
                    self.remote_body_worker = None;
                    for (target, result) in completion.targets {
                        if self
                            .remote_bodies
                            .get(&target.body_id)
                            .is_none_or(|demand| {
                                !demand.preparation.definition_eq(&target.preparation)
                                    || demand.demand != target.demand
                            })
                        {
                            continue;
                        }
                        let Some(guid) = target.body_id.authoritative_guid() else {
                            continue;
                        };
                        let Some(current) = self.bodies.remote_target(world, guid) else {
                            continue;
                        };
                        if !current.preparation.definition_eq(&target.preparation)
                            || current.demand != target.demand
                        {
                            continue;
                        }
                        let configuration = match result.and_then(|physical| {
                            prepare_initial_configuration(
                                world,
                                guid,
                                physical,
                                target.demand,
                                current.preparation.object_scale(),
                            )
                        }) {
                            Ok(physical) => physical,
                            Err(cause) => {
                                log::warn!(
                                    "client remote body {:?} is unavailable: {cause}",
                                    target.body_id
                                );
                                self.remote_bodies
                                    .get_mut(&target.body_id)
                                    .expect("matching remote demand vanished during completion")
                                    .status = ClientRemoteBodyStatus::Unavailable;
                                continue;
                            }
                        };
                        let Some(body) = world.scene.body(target.body_id) else {
                            continue;
                        };
                        let initial_cell = body.pose.is_indoors().then_some(body.pose.landblock_id);
                        let Some(outcome) = world.scene.set_dynamic_physical_body(
                            target.body_id,
                            Some(configuration),
                            self.bodies.remote_filter(),
                            initial_cell,
                        ) else {
                            continue;
                        };
                        world.synchronize_entity_contact_status(guid);
                        self.remote_bodies
                            .get_mut(&target.body_id)
                            .expect("matching remote demand vanished during installation")
                            .status = ClientRemoteBodyStatus::Prepared;
                        if outcome.change
                            != holtburger_world::PhysicalBodyReconfiguration::Unchanged
                        {
                            events.push(WorldEvent::RuntimeBodyChanged {
                                body_id: target.body_id,
                            });
                        }
                    }
                    stranded_remote_bodies.extend(self.remote_bodies.iter().filter_map(
                        |(&body_id, demand)| {
                            (demand.status == ClientRemoteBodyStatus::Preparing).then_some(body_id)
                        },
                    ));
                }
            }
        }
        self.start_pending_remote_body_loading();
        for body_id in stranded_remote_bodies {
            if let Some(demand) = self.remote_bodies.get_mut(&body_id)
                && demand.status == ClientRemoteBodyStatus::Preparing
            {
                demand.status = ClientRemoteBodyStatus::Pending;
                self.remote_bodies_may_have_pending = true;
            }
        }
        events
    }

    /// Retires in-flight work after a teleport/reset while retaining installed static topology.
    pub fn invalidate(&mut self) {
        self.scene_generation = self.scene_generation.saturating_add(1);
        self.body_generation = self.body_generation.saturating_add(1);
        self.remote_body_generation = self.remote_body_generation.saturating_add(1);
        self.scene_worker.take().inspect(|worker| worker.abort());
        self.body_worker.take().inspect(|worker| worker.abort());
        self.remote_body_worker
            .take()
            .inspect(|worker| worker.abort());
        self.residency.retire_pending();
        self.scene_context = None;
        self.body_target = None;
        self.body_readiness = ClientBodyReadiness::Waiting;
        self.remote_bodies.clear();
        self.remote_bodies_may_have_pending = false;
        self.remote_observation_cursor = None;
    }

    /// Retires the character-scoped debug policy at logout, including any remaining body.
    pub(in crate::client) fn reset_entity_collision_override(
        &mut self,
        world: &mut WorldState,
    ) -> bool {
        if let Some(player) = self.entity_response_override.take() {
            if matches!(self.bodies, ClientBodyPolicy::Physical(_)) {
                world.scene.set_physical_collision_exclusion(
                    SpatialBodyId::LocalPlayer(player),
                    holtburger_world::PhysicalCollisionExclusions::ENTITY_RESPONSE,
                    false,
                );
            }
            true
        } else {
            false
        }
    }

    pub fn clear(&mut self) {
        if self.scene_context.is_some()
            || self.body_target.is_some()
            || !self.remote_bodies.is_empty()
            || self.residency.snapshot().revision != 0
            || !matches!(self.body_readiness, ClientBodyReadiness::Waiting)
        {
            self.invalidate();
            self.residency = SimulationSceneResidency::default();
        }
    }

    fn scene_target_from_world(world: &WorldState) -> Option<ClientSceneTarget> {
        let guid = world.player.guid;
        if guid == Guid::NULL {
            return None;
        }
        let entity = world.player_entity()?;
        let position = entity.position;
        // Login can establish the entity before its position arrives. Only the complete cell
        // ID zero means unpositioned; cells in landblock region zero remain valid.
        if position.landblock_id == Guid::NULL {
            return None;
        }
        Some(ClientSceneTarget {
            player: ClientPlayerIdentity {
                guid,
                instance_sequence: entity.instance_sequence(),
            },
            position,
        })
    }

    fn body_target_from_world(&self, world: &WorldState) -> Option<ClientBodyTarget> {
        let scene = Self::scene_target_from_world(world)?;
        match self.bodies {
            ClientBodyPolicy::Physical(_) => {
                let facts = client_player_body_facts(world).ok()?;
                Some(ClientBodyTarget {
                    player: scene.player,
                    demand: local_player_physical_demand(facts.physics),
                    facts,
                })
            }
            ClientBodyPolicy::Navigation(_) => {
                let entity = world.player_entity()?;
                let setup_did = entity
                    .properties
                    .get_data_prop(PropertyDataId::Setup)
                    .map(|did| did.0)?;
                let physics = entity.physics.effective();
                // Model-free local settling ignores appearance/WCID/motion-table churn so equipment
                // changes never trigger spurious body reloads.
                let facts = ClientEntityBodyFacts {
                    is_contact_character: is_contact_character(world.player.guid, entity),
                    guid: entity.guid,
                    instance_sequence: entity.instance_sequence(),
                    wcid: 0,
                    appearance: Default::default(),
                    physics,
                    setup_did,
                    motion_table_did: None,
                    object_scale: entity.scale.effective(),
                    placement_frame: 0,
                    friction: property_f32(&entity.properties, PropertyFloat::Friction),
                    elasticity: property_f32(&entity.properties, PropertyFloat::Elasticity),
                };
                Some(ClientBodyTarget {
                    player: scene.player,
                    demand: LocalPhysicalDemand {
                        target: LocalTargetDemand::Absent,
                        integration: LocalIntegrationDemand::Eligible,
                    },
                    facts,
                })
            }
        }
    }

    /// Missing body facts retire only body work; static coverage remains independently useful.
    fn retire_local_body_preparation(&mut self) {
        if self.body_target.is_some()
            || !matches!(self.body_readiness, ClientBodyReadiness::Waiting)
        {
            self.body_worker.take().inspect(|worker| worker.abort());
            self.body_generation = self.body_generation.saturating_add(1);
            self.body_target = None;
            self.body_readiness = ClientBodyReadiness::Waiting;
        }
    }

    /// Resolves content off-thread, then selects owner demand from its authoritative class.
    fn observe_scene_context(&mut self, position: WorldPosition) {
        let owner = Guid((position.landblock_id.0 & 0xffff_0000) | 0xffff);
        if self
            .scene_context
            .as_ref()
            .is_none_or(|context| context.owner != owner)
        {
            if let Some(worker) = self.scene_worker.take() {
                worker.abort();
                self.residency.retire_pending();
            }
            self.scene_generation = self.scene_generation.saturating_add(1);
            let generation = self.scene_generation;
            self.scene_context = Some(ClientSceneContext {
                owner,
                state: ClientSceneContextState::Pending,
            });
            let source = self.scenes.clone();
            let completion_tx = self.completion_tx.clone();
            self.scene_worker = Some(tokio::spawn(async move {
                let result = tokio::task::spawn_blocking(move || {
                    source.load_scene_class(owner.0)?.ok_or_else(|| {
                        anyhow!("Collision owner {:#010X} is absent from content", owner.0)
                    })
                })
                .await
                .map_err(|error| format!("Collision classification worker failed: {error}"))
                .and_then(|result| result.map_err(|error| format!("{error:#}")));
                let _ = completion_tx.send(ClientSpatialCompletion::Context(
                    ClientSceneContextCompletion {
                        generation,
                        owner,
                        result,
                    },
                ));
            }));
            return;
        }
        let Some(ClientSceneContext {
            state: ClientSceneContextState::Ready(class),
            ..
        }) = &self.scene_context
        else {
            return;
        };
        let interest = match class {
            LandblockSceneClass::DungeonOnly => {
                SimulationSceneInterest::new([owner]).expect("authored owner is normalized")
            }
            LandblockSceneClass::OutdoorOnly | LandblockSceneClass::OutdoorWithEnvCells => {
                SimulationSceneInterest::follow_neighborhood(
                    position,
                    CLIENT_COLLISION_OWNER_RADIUS,
                    CLIENT_COLLISION_EXIT_MARGIN,
                    self.residency.desired_interest(),
                )
                .expect("known player owner and configured radii are valid")
            }
        };
        if let Some(request) = self.residency.request_interest(interest) {
            self.start_scene_loading(request);
        }
    }

    fn start_scene_loading(&mut self, request: SimulationSceneRequest) {
        self.scene_worker.take().inspect(|worker| worker.abort());
        self.scene_generation = self.scene_generation.saturating_add(1);
        let generation = self.scene_generation;
        let source = self.scenes.clone();
        let completion_tx = self.completion_tx.clone();
        self.scene_worker = Some(tokio::spawn(async move {
            let request_for_worker = request.clone();
            let outcomes = tokio::task::spawn_blocking(move || {
                resolve_scene_request(source.as_ref(), &request_for_worker)
            })
            .await
            .unwrap_or_else(|error| {
                request
                    .owners
                    .iter()
                    .map(|operation| SimulationSceneOwnerOutcome::Failed {
                        owner: operation.owner(),
                        cause: format!("client collision worker failed: {error}"),
                    })
                    .collect()
            });
            let _ = completion_tx.send(ClientSpatialCompletion::Scene(ClientSceneCompletion {
                generation,
                batch: SimulationSceneBatchCompletion {
                    content_source_generation: request.content_source_generation,
                    request_revision: request.request_revision,
                    outcomes,
                },
            }));
        }));
    }

    fn start_body_loading(&mut self, target: ClientBodyTarget, source: Arc<dyn ClientBodySource>) {
        self.body_worker.take().inspect(|worker| worker.abort());
        self.body_generation = self.body_generation.saturating_add(1);
        self.next_body_request = self.next_body_request.saturating_add(1);
        let generation = self.body_generation;
        let request = self.next_body_request;
        let completion_tx = self.completion_tx.clone();
        let completion_target = target.clone();
        let worker_target = target.clone();
        self.body_target = Some(target.clone());
        self.body_readiness = ClientBodyReadiness::Preparing {
            player: target.player,
            request,
        };
        self.body_worker = Some(tokio::spawn(async move {
            let result = tokio::task::spawn_blocking(move || {
                source
                    .prepare_body(worker_target.facts)
                    .context("could not prepare local-player physical body")
            })
            .await
            .map_err(|error| anyhow!("client body worker failed: {error}"))
            .and_then(|result| result)
            .map_err(|error| format!("{error:#}"));
            let _ = completion_tx.send(ClientSpatialCompletion::Body(Box::new(
                ClientBodyCompletion {
                    generation,
                    request,
                    target: completion_target,
                    result,
                },
            )));
        }));
    }

    fn reconcile_remote_target(
        &mut self,
        world: &mut WorldState,
        guid: Guid,
        events: &mut Vec<WorldEvent>,
    ) {
        let body_id = SpatialBodyId::Entity(guid);
        let Some(target) = self.bodies.remote_target(world, guid) else {
            if self.remote_bodies.remove(&body_id).is_some() {
                remove_physical_body(world, body_id, events);
            }
            return;
        };

        if let Some(existing) = self.remote_bodies.get_mut(&body_id) {
            if target.preparation.definition_eq(&existing.preparation)
                && target.demand == existing.demand
            {
                // Hide and reveal may be admitted before this observer runs. Matching final
                // facts do not prove that the body survived the intermediate state change.
                let needs_preparation = match existing.status {
                    ClientRemoteBodyStatus::Prepared => world
                        .scene
                        .body(body_id)
                        .is_none_or(|body| body.physical.is_none()),
                    ClientRemoteBodyStatus::Preparing => self.remote_body_worker.is_none(),
                    ClientRemoteBodyStatus::Pending | ClientRemoteBodyStatus::Unavailable => false,
                };
                if needs_preparation {
                    existing.status = ClientRemoteBodyStatus::Pending;
                    self.remote_bodies_may_have_pending = true;
                }
                return;
            }
            if existing.preparation.preparation_eq(&target.preparation)
                && reconfigure_physical_body(
                    world,
                    target.body_id,
                    target.preparation.physics(),
                    target.demand,
                    events,
                )
            {
                existing.preparation = target.preparation;
                existing.demand = target.demand;
                existing.status = ClientRemoteBodyStatus::Prepared;
                return;
            }
            remove_physical_body(world, body_id, events);
        }

        self.remote_bodies_may_have_pending = true;
        self.remote_bodies.insert(
            body_id,
            ClientRemoteBodyDemand {
                preparation: target.preparation,
                demand: target.demand,
                status: ClientRemoteBodyStatus::Pending,
            },
        );
    }

    fn observe_remote_bodies(&mut self, world: &mut WorldState) -> Vec<WorldEvent> {
        use holtburger_world::WorldObservationChanges;

        let dirty_guids: Option<Vec<Guid>> = match self
            .remote_observation_cursor
            .as_ref()
            .map(|cursor| world.observation_changes_since(cursor))
        {
            Some(WorldObservationChanges::UpToDate) => {
                self.start_pending_remote_body_loading();
                return Vec::new();
            }
            Some(WorldObservationChanges::Delta {
                entities,
                scene,
                motion,
            }) => {
                let mut guids: Vec<Guid> = entities
                    .into_iter()
                    .chain(scene)
                    .chain(motion)
                    .map(|entry| entry.guid)
                    .collect();
                if guids.len() > 1 {
                    guids.sort_unstable();
                    guids.dedup();
                }
                Some(guids)
            }
            Some(WorldObservationChanges::FullResync { .. }) | None => None,
        };

        let candidate_guids = match dirty_guids {
            Some(guids) => guids,
            None => {
                let mut guids: Vec<Guid> =
                    world.entities.iter().map(|entity| entity.guid).collect();
                guids.extend(
                    self.remote_bodies
                        .keys()
                        .filter_map(|body_id| body_id.authoritative_guid()),
                );
                if guids.len() > 1 {
                    guids.sort_unstable();
                    guids.dedup();
                }
                guids
            }
        };

        let mut events = Vec::new();
        for guid in candidate_guids {
            self.reconcile_remote_target(world, guid, &mut events);
        }

        // Capture after reconciling so scene writes performed here do not re-dirty our own cursor.
        self.remote_observation_cursor = Some(world.observation_cursor());
        self.start_pending_remote_body_loading();
        events
    }

    fn start_pending_remote_body_loading(&mut self) {
        if self.remote_body_worker.is_some() || !self.remote_bodies_may_have_pending {
            return;
        }
        self.remote_bodies_may_have_pending = false;
        let pending = self
            .remote_bodies
            .iter_mut()
            .filter(|(_, demand)| demand.status == ClientRemoteBodyStatus::Pending)
            .map(|(&body_id, demand)| {
                demand.status = ClientRemoteBodyStatus::Preparing;
                ClientRemoteBodyTarget {
                    body_id,
                    preparation: demand.preparation.clone(),
                    demand: demand.demand,
                }
            })
            .collect::<Vec<_>>();
        if !pending.is_empty() {
            self.start_remote_body_loading(pending);
        }
    }

    fn start_remote_body_loading(&mut self, targets: Vec<ClientRemoteBodyTarget>) {
        let generation = self.remote_body_generation;
        let completion_tx = self.completion_tx.clone();
        self.remote_body_worker = Some(tokio::spawn(async move {
            let failed_targets = targets.clone();
            let prepared = tokio::task::spawn_blocking(move || {
                targets
                    .into_iter()
                    .map(|target| {
                        let result = target
                            .preparation
                            .clone()
                            .prepare()
                            .map_err(|error| format!("{error:#}"));
                        (target, result)
                    })
                    .collect::<Vec<_>>()
            })
            .await;
            let targets = match prepared {
                Ok(targets) => targets,
                Err(error) => {
                    let cause = format!("client remote body worker failed: {error}");
                    failed_targets
                        .into_iter()
                        .map(|target| (target, Err(cause.clone())))
                        .collect()
                }
            };
            let _ = completion_tx.send(ClientSpatialCompletion::RemoteBodies(
                ClientRemoteBodyCompletion {
                    generation,
                    targets,
                },
            ));
        }));
    }
}

fn local_player_physical_demand(physics: EffectiveEntityPhysicsState) -> LocalPhysicalDemand {
    LocalPhysicalDemand {
        target: if physics.dynamic_collision.target != EntityCollisionParticipation::Suppressed
            && !physics.dynamic_collision.missile
        {
            LocalTargetDemand::Retained
        } else {
            LocalTargetDemand::Absent
        },
        integration: LocalIntegrationDemand::Eligible,
    }
}

/// Physical candidates must wait for content preparation instead of using collision-free projection.
pub(in crate::client) fn remote_body_requires_physics(
    world: &WorldState,
    guid: Guid,
    policy: ClientMovementPolicy,
) -> bool {
    match policy {
        ClientMovementPolicy::Physical => client_remote_body_target(world, guid).is_some(),
        // Reduced prediction never silently bypasses shell constraints when setup facts or
        // supported physics are unavailable. Attachments retain their existing parent ownership.
        ClientMovementPolicy::Navigation => {
            guid != world.player.guid
                && world.entities.get(guid).is_some_and(|entity| {
                    entity.attachment().is_none()
                        && entity.physics.effective().motion_policy
                            == holtburger_world::EntityMotionPolicy::Simulate
                })
        }
    }
}

/// Resolves complete positive physical demand from current authoritative client facts.
fn client_remote_body_target(
    world: &WorldState,
    guid: Guid,
) -> Option<ClientPhysicalRemoteBodyTarget> {
    let entity = world.entities.get(guid)?;
    let body_id = SpatialBodyId::Entity(guid);
    if guid == world.player.guid
        || entity.attachment().is_some()
        || entity.physics.effective().motion_policy
            == holtburger_world::EntityMotionPolicy::ServerPositionOnly
        || !entity.physics.effective().supports_local_simulation()
    {
        return None;
    }
    let body = world.scene.body(body_id)?;
    body.authoritative_pose()?;
    let facts = client_entity_body_facts(world, guid).ok()?;
    let target = if facts.physics.dynamic_collision.target
        != EntityCollisionParticipation::Suppressed
        && !facts.physics.dynamic_collision.missile
    {
        LocalTargetDemand::Retained
    } else {
        LocalTargetDemand::Absent
    };
    let has_integration_work = facts.is_contact_character
        || facts.physics.response.gravity
        || facts.physics.dynamic_collision.missile
        || world.body_has_simulatable_projection_basis(body_id)
        || body.has_pose_reconciliation_work();
    let integration = if facts.physics.integration_eligibility
        == EntityIntegrationEligibility::Eligible
        && has_integration_work
    {
        LocalIntegrationDemand::Eligible
    } else {
        LocalIntegrationDemand::Excluded
    };
    let demand = LocalPhysicalDemand {
        target,
        integration,
    };
    demand
        .requires_physical_body()
        .then_some(ClientPhysicalRemoteBodyTarget {
            body_id,
            facts,
            demand,
        })
}

fn prepare_initial_configuration(
    world: &mut WorldState,
    guid: Guid,
    physical: DynamicPhysicalBodyDefinition,
    demand: LocalPhysicalDemand,
    scale: f32,
) -> Result<DynamicPhysicalBodyConfiguration, String> {
    let sample = world.initial_authored_collision_pose(guid);
    let previous_body = world
        .runtime_body_id_for_guid(guid)
        .and_then(|id| world.scene.body(id));
    DynamicPhysicalBodyConfiguration::with_object_scale(physical, demand, scale)
        .map_err(|error| error.to_string())?
        .with_collision_pose(sample, previous_body)
        .map_err(|error| error.to_string())
}

fn remove_physical_body(
    world: &mut WorldState,
    body_id: SpatialBodyId,
    events: &mut Vec<WorldEvent>,
) {
    let initial_cell = world
        .scene
        .body(body_id)
        .and_then(|body| body.pose.is_indoors().then_some(body.pose.landblock_id));
    if let Some(outcome) = world.scene.set_dynamic_physical_body(
        body_id,
        None,
        PhysicalCollisionFilter::ALL,
        initial_cell,
    ) && outcome.change != holtburger_world::PhysicalBodyReconfiguration::Unchanged
    {
        events.push(WorldEvent::RuntimeBodyChanged { body_id });
    }
}

fn remove_local_player_physical_body(
    world: &mut WorldState,
    player: ClientPlayerIdentity,
    events: &mut Vec<WorldEvent>,
) {
    remove_physical_body(world, SpatialBodyId::LocalPlayer(player.guid), events);
}

fn reconfigure_local_player_body(
    world: &mut WorldState,
    target: &ClientBodyTarget,
    events: &mut Vec<WorldEvent>,
) -> bool {
    reconfigure_physical_body(
        world,
        SpatialBodyId::LocalPlayer(target.player.guid),
        target.facts.physics,
        target.demand,
        events,
    )
}

fn reconfigure_physical_body(
    world: &mut WorldState,
    body_id: SpatialBodyId,
    physics: EffectiveEntityPhysicsState,
    demand: LocalPhysicalDemand,
    events: &mut Vec<WorldEvent>,
) -> bool {
    let Some((configuration, initial_cell, filter)) = world.scene.body(body_id).and_then(|body| {
        let physical = body.physical.as_ref()?;
        let configuration = physical.dynamic_configuration_for_state(physics, demand)?;
        let initial_cell = body.pose.is_indoors().then_some(body.pose.landblock_id);
        Some((configuration, initial_cell, physical.collision_filter))
    }) else {
        return false;
    };
    let Some(outcome) =
        world
            .scene
            .set_dynamic_physical_body(body_id, Some(configuration), filter, initial_cell)
    else {
        return false;
    };
    if outcome.change != holtburger_world::PhysicalBodyReconfiguration::Unchanged {
        events.push(WorldEvent::RuntimeBodyChanged { body_id });
    }
    true
}

fn resolve_scene_request(
    source: &dyn SceneContentSource,
    request: &SimulationSceneRequest,
) -> Vec<SimulationSceneOwnerOutcome> {
    request
        .owners
        .iter()
        .map(|operation| match operation {
            SimulationSceneOwnerRequest::Retain {
                owner,
                owner_revision,
            } => SimulationSceneOwnerOutcome::Retained {
                owner: *owner,
                owner_revision: *owner_revision,
            },
            SimulationSceneOwnerRequest::RetainAbsent { owner } => {
                SimulationSceneOwnerOutcome::Absent { owner: *owner }
            }
            SimulationSceneOwnerRequest::RetainFailed { owner, cause } => {
                SimulationSceneOwnerOutcome::Failed {
                    owner: *owner,
                    cause: cause.clone(),
                }
            }
            SimulationSceneOwnerRequest::Load { owner } => match source.load_collision(owner.0) {
                Ok(Some(asset)) => SimulationSceneOwnerOutcome::Resident(asset),
                Ok(None) => SimulationSceneOwnerOutcome::Absent { owner: *owner },
                Err(error) => SimulationSceneOwnerOutcome::Failed {
                    owner: *owner,
                    cause: format!("{error:#}"),
                },
            },
        })
        .collect()
}

fn residency_is_indoors(residency: Guid) -> bool {
    residency.0 & 0xffff >= 0x0100
}

impl Drop for ClientCollisionCoordinator {
    fn drop(&mut self) {
        if let Some(worker) = self.scene_worker.take() {
            worker.abort();
        }
        if let Some(worker) = self.body_worker.take() {
            worker.abort();
        }
        if let Some(worker) = self.remote_body_worker.take() {
            worker.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::movement_types::{CharacterDrive, PlayerDriveIntent};
    use crate::client::test_support::captured_actions;
    use crate::client::{
        ClientWorldActivationPhase, ClientWorldActivationState, builder::build_test_client,
        camera::ClientCameraStartRequest, types::ClientState,
    };
    use holtburger_common::properties::{PhysicsState, WorldObjectPropertyAccessorsMut};
    use holtburger_common::{Quaternion, Vector3};
    use holtburger_content::{LandblockCollisionAsset, TerrainCollisionSurface};
    use holtburger_protocol::messages::game_action::GameAction;
    use holtburger_world::{
        AuthoritativeBodyVectors, AuthoritativePoseEffect, DynamicBodyCollisionDefinition,
        DynamicPhysicalBodyDefinition, EntityCollisionReportPolicy, EntityDynamicCollisionPolicy,
        PhysicalBodyDefinition, PhysicalBodyResponsePolicy, PhysicalElasticity, PhysicalFriction,
        PhysicalRestitution, PhysicalSphereSet, PhysicalSurfaceMotion, SpatialBodyId,
    };
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::{Receiver, SyncSender};

    /// Deterministic preparation pause scoped to one test entity.
    struct BodyGate {
        guid: Guid,
        started: SyncSender<()>,
        release: Receiver<()>,
    }

    #[derive(Default)]
    struct FakeSource {
        loaded: Mutex<Vec<u32>>,
        classes: Mutex<BTreeMap<Guid, Result<Option<LandblockSceneClass>, String>>>,
        missing: Mutex<Vec<u32>>,
        prepared: AtomicUsize,
        body_gate: Mutex<Option<BodyGate>>,
        /// Optional flat outdoor terrain used to exercise activation placement before reveal.
        terrain_height: Option<f32>,
    }

    impl SceneContentSource for FakeSource {
        fn load_scene_class(&self, owner: u32) -> Result<Option<LandblockSceneClass>> {
            self.classes
                .lock()
                .unwrap()
                .get(&Guid(owner))
                .cloned()
                .unwrap_or(Ok(Some(LandblockSceneClass::OutdoorOnly)))
                .map_err(anyhow::Error::msg)
        }
        fn load_collision(&self, landblock_id: u32) -> Result<Option<LandblockCollisionAsset>> {
            self.loaded.lock().unwrap().push(landblock_id);
            if self.missing.lock().unwrap().contains(&landblock_id) {
                return Ok(None);
            }
            Ok(Some(LandblockCollisionAsset {
                landblock_id,
                terrain: match self.terrain_height {
                    Some(height) => TerrainCollisionSurface::from_terrain(
                        &holtburger_content::LandblockTerrain {
                            grid_size: 9,
                            tile_size: 24.0,
                            height_indices: vec![0; 81],
                            heights: vec![height; 81],
                            terrain_samples: vec![0; 81],
                            cell_diagonals: holtburger_content::TerrainCellDiagonals::for_landblock(
                                landblock_id,
                            ),
                        },
                    )?,
                    None => TerrainCollisionSurface::empty(),
                },
                static_geometry: Default::default(),
            }))
        }
    }

    impl ClientBodySource for FakeSource {
        fn prepare_body(
            &self,
            facts: ClientEntityBodyFacts,
        ) -> Result<DynamicPhysicalBodyDefinition> {
            self.prepared.fetch_add(1, Ordering::SeqCst);
            if let Some(gate) = self
                .body_gate
                .lock()
                .unwrap()
                .as_ref()
                .filter(|gate| gate.guid == facts.guid)
            {
                gate.started.send(()).unwrap();
                gate.release.recv().unwrap();
            }
            let spheres = PhysicalSphereSet::new(
                holtburger_common::Sphere {
                    center: Vector3::new(0.0, 0.0, 0.5),
                    radius: 0.5,
                },
                None,
            )?;
            let movement = PhysicalBodyDefinition::grounded(
                spheres,
                holtburger_world::GroundedConfig {
                    gravity: -9.8,
                    walkable_normal_z: holtburger_world::RETAIL_WALKABLE_NORMAL_Z,
                    landing_normal_z: holtburger_world::RETAIL_LANDING_NORMAL_Z,
                    airborne_step_down_height: holtburger_world::RETAIL_AIRBORNE_STEP_DOWN_HEIGHT,
                    step_up_height: 0.6,
                    step_down_height: 1.5,
                    edge_protection: holtburger_world::EdgeProtection::Creature,
                    minimum_stair_rise: 0.0005,
                },
            )?;
            Ok(DynamicPhysicalBodyDefinition {
                movement,
                response_policy: PhysicalBodyResponsePolicy {
                    restitution: PhysicalRestitution::Elastic(PhysicalElasticity::DEFAULT),
                    friction: PhysicalFriction::DEFAULT,
                    surface_motion: PhysicalSurfaceMotion::Stable,
                    align_path: false,
                },
                entity_collision: DynamicBodyCollisionDefinition {
                    player_collision: None,
                    contact_response: holtburger_world::EntityContactResponse::Character(
                        holtburger_world::EntityIntegrationEligibility::Eligible,
                    ),
                    target_geometry: Arc::new(holtburger_world::PreparedEntityTargetGeometry {
                        setup_radius: 0.5,
                        setup_height: 1.0,
                        collision_animations: Default::default(),
                        physics_bsp_parts: Vec::new(),
                        fallback_setup_did: 0,
                        fallback_shapes: Vec::new(),
                        fallback_scale: holtburger_content::ColliderScale::uniform(1.0).unwrap(),
                    }),
                    dynamic_collision: EntityDynamicCollisionPolicy {
                        is_static: false,
                        target: holtburger_world::EntityCollisionParticipation::Solid,
                        mover_accepts_response: true,
                        accepts_peer_reports: true,
                        missile: false,
                        path_clipped: false,
                    },
                    reporting: EntityCollisionReportPolicy {
                        enabled: false,
                        as_environment: false,
                    },
                    uses_physics_bsp: false,
                    elasticity: PhysicalElasticity::DEFAULT,
                    default_animation_available: false,
                    default_script_available: false,
                },
            })
        }
    }

    fn position(owner: u32) -> WorldPosition {
        WorldPosition {
            landblock_id: Guid(owner),
            coords: Vector3::new(96.0, 96.0, 0.0),
            rotation: Quaternion::identity(),
        }
    }

    #[test]
    fn collision_interest_is_bounded_and_normalized_at_edges() {
        let interest = SimulationSceneInterest::prefetch_neighborhood(
            position(0x0000_0001),
            CLIENT_COLLISION_OWNER_RADIUS,
        )
        .unwrap();
        assert_eq!(
            interest.owners(),
            &[
                Guid(0x0000_ffff),
                Guid(0x0001_ffff),
                Guid(0x0100_ffff),
                Guid(0x0101_ffff),
            ]
        );

        let center = SimulationSceneInterest::prefetch_neighborhood(
            position(0x1234_0100),
            CLIENT_COLLISION_OWNER_RADIUS,
        )
        .unwrap();
        assert_eq!(center.owners().len(), 9);
        assert!(center.owners().contains(&Guid(0x1233_ffff)));
        assert!(center.owners().contains(&Guid(0x1235_ffff)));
    }

    fn facts(world: &mut WorldState, guid: Guid) {
        let entity = world
            .entities
            .get_mut(guid)
            .expect("seeded player should exist");
        entity.wcid = Some(0x0100_0001);
        entity
            .properties
            .set_did_prop(PropertyDataId::Setup, Guid(0x0200_0001));
        entity
            .properties
            .set_float_prop(PropertyFloat::DefaultScale, 1.0);
    }

    fn remote_demand_for_state(
        state: PhysicsState,
        velocity: Vector3,
    ) -> Option<LocalPhysicalDemand> {
        let mut world = WorldState::synthetic();
        let guid = Guid(0x7000_0042);
        world.add_entity(holtburger_world::entity::Entity::new(
            guid,
            "Remote".to_owned(),
            position(0x1234_0002),
        ));
        facts(&mut world, guid);
        let entity = world.entities.get_mut(guid).unwrap();
        entity
            .physics
            .reconcile(holtburger_world::resolve_effective_entity_physics_state(
                state,
            ));
        entity.velocity = velocity;
        client_remote_body_target(&world, guid).map(|target| target.demand)
    }

    #[test]
    fn character_identity_keeps_zero_gravity_rest_mobile_without_promoting_obstacles() {
        use holtburger_common::properties::{ItemType, ObjectDescriptionFlag, PropertyInt};
        for (flags, item_type, character) in [
            (ObjectDescriptionFlag::PLAYER, ItemType::empty(), true),
            (ObjectDescriptionFlag::ATTACKABLE, ItemType::CREATURE, true),
            (ObjectDescriptionFlag::DOOR, ItemType::CREATURE, false),
            (ObjectDescriptionFlag::CORPSE, ItemType::CREATURE, false),
            (ObjectDescriptionFlag::VENDOR, ItemType::CREATURE, false),
            (ObjectDescriptionFlag::empty(), ItemType::MISC, false),
        ] {
            let mut world = WorldState::synthetic();
            let guid = Guid(0x7000_0042);
            world.add_entity(holtburger_world::entity::Entity::new(
                guid,
                "Fixture".to_owned(),
                position(0x1234_0002),
            ));
            facts(&mut world, guid);
            let entity = world.entities.get_mut(guid).unwrap();
            entity.flags = flags;
            entity
                .properties
                .set_int_prop(PropertyInt::ItemType, item_type.bits() as i32);
            entity
                .physics
                .reconcile(holtburger_world::resolve_effective_entity_physics_state(
                    PhysicsState::empty(),
                ));
            let target = client_remote_body_target(&world, guid).unwrap();
            assert_eq!(target.facts.is_contact_character, character);
            assert_eq!(
                target.demand.integration,
                if character {
                    LocalIntegrationDemand::Eligible
                } else {
                    LocalIntegrationDemand::Excluded
                }
            );
        }
    }

    #[test]
    fn remote_demand_requires_positive_target_or_integration_work() {
        assert_eq!(
            remote_demand_for_state(
                PhysicsState::ETHEREAL | PhysicsState::IGNORE_COLLISIONS,
                Vector3::zero(),
            ),
            None,
            "suppressed zero-gravity zero-work entities remain pose-only"
        );
        assert_eq!(
            remote_demand_for_state(PhysicsState::empty(), Vector3::zero()),
            Some(LocalPhysicalDemand {
                target: LocalTargetDemand::Retained,
                integration: LocalIntegrationDemand::Excluded,
            }),
            "solid zero-work entities retain target geometry without becoming movers"
        );
        assert_eq!(
            remote_demand_for_state(PhysicsState::GRAVITY, Vector3::zero()),
            Some(LocalPhysicalDemand {
                target: LocalTargetDemand::Retained,
                integration: LocalIntegrationDemand::Eligible,
            }),
        );
        assert_eq!(
            remote_demand_for_state(PhysicsState::MISSILE, Vector3::zero()),
            Some(LocalPhysicalDemand {
                target: LocalTargetDemand::Absent,
                integration: LocalIntegrationDemand::Eligible,
            }),
        );
        assert_eq!(
            remote_demand_for_state(
                PhysicsState::ETHEREAL | PhysicsState::IGNORE_COLLISIONS,
                Vector3::new(1.0, 0.0, 0.0),
            ),
            Some(LocalPhysicalDemand {
                target: LocalTargetDemand::Absent,
                integration: LocalIntegrationDemand::Eligible,
            }),
            "retained vectors promote an otherwise pose-only body"
        );
        assert_eq!(
            remote_demand_for_state(PhysicsState::STATIC, Vector3::new(1.0, 0.0, 0.0),),
            None,
            "unsupported state remains a validation gate after positive work"
        );
    }

    #[test]
    fn pending_reconciliation_is_positive_integration_work() {
        let mut world = WorldState::synthetic();
        let guid = Guid(0x7000_0042);
        let initial = position(0x1234_0002);
        world.add_entity(holtburger_world::entity::Entity::new(
            guid,
            "Remote".to_owned(),
            initial,
        ));
        facts(&mut world, guid);
        world.entities.get_mut(guid).unwrap().physics.reconcile(
            holtburger_world::resolve_effective_entity_physics_state(
                PhysicsState::ETHEREAL | PhysicsState::IGNORE_COLLISIONS,
            ),
        );
        let target = WorldPosition {
            coords: initial.coords + Vector3::new(1.0, 0.0, 0.0),
            ..initial
        };
        assert!(world.scene.apply_authoritative_body_effect(
            SpatialBodyId::Entity(guid),
            AuthoritativePoseEffect::Interpolate {
                pose: target,
                keep_heading: false,
                adjusted_max_speed_mps: None,
            },
            AuthoritativeBodyVectors {
                velocity: Vector3::zero(),
                acceleration: Vector3::zero(),
                omega: Vector3::zero(),
            },
            Instant::now(),
        ));

        assert_eq!(
            client_remote_body_target(&world, guid).map(|target| target.demand),
            Some(LocalPhysicalDemand {
                target: LocalTargetDemand::Absent,
                integration: LocalIntegrationDemand::Eligible,
            })
        );
    }

    async fn wait_for_readiness(
        coordinator: &mut ClientCollisionCoordinator,
        world: &mut WorldState,
        predicate: impl Fn(&ClientBodyReadiness) -> bool,
    ) {
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            loop {
                let _ = coordinator.poll(world, Instant::now());
                if predicate(&coordinator.body_readiness()) {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("client collision worker did not publish readiness within one second");
    }

    async fn wait_for_scene_revision(
        coordinator: &mut ClientCollisionCoordinator,
        world: &mut WorldState,
        revision: u64,
    ) {
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            loop {
                let _ = coordinator.poll(world, Instant::now());
                if coordinator.snapshot().revision == revision {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("client collision worker did not publish the expected scene revision");
    }

    #[tokio::test]
    async fn environment_provider_is_independent_of_physical_body_preparation() {
        let mut world = WorldState::synthetic();
        let guid = Guid(0x5000_0001);
        let destination = Guid(0x1234_0001);
        world.seed_local_player_entity(guid, "Player", position(destination.0));
        facts(&mut world, guid);
        let scenes = Arc::new(FakeSource::default());
        let bodies = Arc::new(FakeSource::default());
        let mut coordinator = ClientCollisionCoordinator::with_policy(
            scenes.clone(),
            ClientBodyPolicy::Physical(bodies.clone()),
        );
        coordinator.observe(&mut world);
        wait_for_readiness(&mut coordinator, &mut world, |readiness| {
            matches!(readiness, ClientBodyReadiness::Ready { .. })
        })
        .await;
        wait_for_scene_revision(&mut coordinator, &mut world, 1).await;
        assert!(coordinator.destination_scene_ready(destination).unwrap());
        assert!(!scenes.loaded.lock().unwrap().is_empty());
        assert_eq!(scenes.prepared.load(Ordering::SeqCst), 0);
        assert!(bodies.loaded.lock().unwrap().is_empty());
        assert_eq!(bodies.prepared.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn collision_preparation_waits_for_position_and_accepts_region_zero() {
        for destination in [Guid(0x1234_0001), Guid(0x0000_0001)] {
            let mut world = WorldState::synthetic();
            let guid = Guid(0x5000_0001);
            world.seed_local_player_entity(guid, "Player", WorldPosition::default());
            facts(&mut world, guid);
            let source = Arc::new(FakeSource::default());
            let mut coordinator = ClientCollisionCoordinator::new(source.clone());

            coordinator.observe(&mut world);
            coordinator.poll(&mut world, Instant::now());
            assert!(coordinator.scene_context.is_none());
            assert!(coordinator.scene_worker.is_none());
            assert!(coordinator.body_worker.is_none());
            assert!(source.loaded.lock().unwrap().is_empty());
            assert_eq!(source.prepared.load(Ordering::SeqCst), 0);
            assert!(matches!(
                coordinator.body_readiness(),
                ClientBodyReadiness::Waiting
            ));

            world.sync_player_position(position(destination.0));
            coordinator.observe(&mut world);
            wait_for_scene_revision(&mut coordinator, &mut world, 1).await;
            wait_for_readiness(&mut coordinator, &mut world, |readiness| {
                matches!(readiness, ClientBodyReadiness::Ready { .. })
            })
            .await;
            assert!(coordinator.destination_scene_ready(destination).unwrap());
            assert_eq!(source.prepared.load(Ordering::SeqCst), 1);
        }
    }

    #[tokio::test]
    async fn classification_completion_waits_for_a_positioned_player() {
        let mut world = WorldState::synthetic();
        let guid = Guid(0x5000_0001);
        world.seed_local_player_entity(guid, "Player", position(0x0000_0001));
        let source = Arc::new(FakeSource::default());
        let mut coordinator = ClientCollisionCoordinator::new(source.clone());
        let owner = Guid(0x0000_ffff);
        // Deliver classification directly to exercise publication after the live pose is lost.
        coordinator.scene_context = Some(ClientSceneContext {
            owner,
            state: ClientSceneContextState::Pending,
        });
        coordinator
            .completion_tx
            .send(ClientSpatialCompletion::Context(
                ClientSceneContextCompletion {
                    generation: coordinator.scene_generation,
                    owner,
                    result: Ok(LandblockSceneClass::OutdoorOnly),
                },
            ))
            .unwrap();
        world.entities.get_mut(guid).unwrap().position = WorldPosition::default();

        coordinator.poll(&mut world, Instant::now());
        assert!(matches!(
            coordinator.scene_context,
            Some(ClientSceneContext {
                state: ClientSceneContextState::Pending,
                ..
            })
        ));
        assert!(coordinator.scene_worker.is_none());
        assert!(source.loaded.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn scene_residency_survives_missing_body_facts_and_later_body_hydration() {
        let mut world = WorldState::synthetic();
        let guid = Guid(0x5000_0001);
        let destination = Guid(0x1234_0001);
        world.seed_local_player_entity(guid, "Player", position(destination.0));
        let source = Arc::new(FakeSource::default());
        let mut coordinator = ClientCollisionCoordinator::new(source.clone());

        coordinator.observe(&mut world);
        wait_for_scene_revision(&mut coordinator, &mut world, 1).await;
        assert!(coordinator.destination_scene_ready(destination).unwrap());
        assert!(matches!(
            coordinator.body_readiness(),
            ClientBodyReadiness::Waiting
        ));
        assert_eq!(source.prepared.load(Ordering::SeqCst), 0);
        let scene_revision = coordinator.snapshot().revision;
        let scene_loads = source.loaded.lock().unwrap().len();

        coordinator.observe(&mut world);
        assert_eq!(coordinator.snapshot().revision, scene_revision);
        facts(&mut world, guid);
        coordinator.observe(&mut world);
        wait_for_readiness(&mut coordinator, &mut world, |readiness| {
            matches!(readiness, ClientBodyReadiness::Ready { .. })
        })
        .await;
        assert_eq!(coordinator.snapshot().revision, scene_revision);
        assert_eq!(source.loaded.lock().unwrap().len(), scene_loads);
        assert_eq!(source.prepared.load(Ordering::SeqCst), 1);
    }

    async fn wait_for_physical_body(
        coordinator: &mut ClientCollisionCoordinator,
        world: &mut WorldState,
        body_id: SpatialBodyId,
    ) {
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            loop {
                let _ = coordinator.poll(world, Instant::now());
                if world
                    .scene
                    .body(body_id)
                    .is_some_and(|body| body.physical.is_some())
                {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("client collision worker did not install the expected physical body");
    }

    #[cfg(feature = "runtime-fixture")]
    #[tokio::test]
    async fn fixture_content_barrier_publishes_body_and_successor_scene_jobs() {
        let mut world = WorldState::synthetic();
        let guid = Guid(0x5000_0001);
        let destination = Guid(0x1234_0001);
        world.seed_local_player_entity(guid, "Player", position(destination.0));
        facts(&mut world, guid);
        let source = Arc::new(FakeSource::default());
        let mut coordinator = ClientCollisionCoordinator::new(source.clone());
        coordinator.observe(&mut world);
        let mut waited = std::time::Duration::ZERO;
        coordinator
            .poll_fixture_content(&mut world, Instant::now(), &mut waited)
            .await
            .unwrap();
        assert!(matches!(
            coordinator.body_readiness,
            ClientBodyReadiness::Ready { .. }
        ));
        assert!(coordinator.destination_scene_ready(destination).unwrap());
        let expected_owners = SimulationSceneInterest::prefetch_neighborhood(
            position(destination.0),
            CLIENT_COLLISION_OWNER_RADIUS,
        )
        .unwrap();
        assert_eq!(
            source.loaded.lock().unwrap().len(),
            expected_owners.owners().len()
        );
        assert_eq!(source.prepared.load(Ordering::SeqCst), 1);
        let revision = coordinator.snapshot().revision;
        let previous_wait = waited;
        assert!(
            coordinator
                .poll_fixture_content(&mut world, Instant::now(), &mut waited)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(coordinator.snapshot().revision, revision);
        assert_eq!(waited, previous_wait);
    }

    #[tokio::test]
    async fn destination_readiness_distinguishes_loading_from_terminal_content_outcomes() {
        let destination = Guid(0x0007_0179);
        let owner = Guid(0x0007_ffff);
        for (outcome, expected) in [
            (
                SimulationSceneOwnerOutcome::Absent { owner },
                "is absent from content",
            ),
            (
                SimulationSceneOwnerOutcome::Failed {
                    owner,
                    cause: "decode failed".into(),
                },
                "collision loading failed: decode failed",
            ),
            (
                SimulationSceneOwnerOutcome::Resident(LandblockCollisionAsset {
                    landblock_id: owner.0,
                    terrain: TerrainCollisionSurface::empty(),
                    static_geometry: Default::default(),
                }),
                "does not contain destination",
            ),
        ] {
            let mut coordinator = ClientCollisionCoordinator::new(Arc::new(FakeSource::default()));
            let interest =
                SimulationSceneInterest::prefetch_neighborhood(position(destination.0), 0).unwrap();
            let request = coordinator.residency.request_interest(interest).unwrap();
            assert!(!coordinator.destination_scene_ready(destination).unwrap());
            coordinator
                .residency
                .publish(SimulationSceneBatchCompletion {
                    content_source_generation: request.content_source_generation,
                    request_revision: request.request_revision,
                    outcomes: vec![outcome],
                })
                .unwrap();
            let mut client = build_test_client(ClientState::EnteringWorld);
            let guid = Guid(0x5000_0001);
            client
                .world
                .seed_local_player_entity(guid, "Player", position(destination.0));
            client.start_world_activation(ClientWorldActivationState::Teleport, guid);
            client.portal.activation.as_mut().unwrap().phase =
                ClientWorldActivationPhase::TeleportDestinationInstalled;
            client.collision_coordinator = Some(coordinator);
            let error = client.try_complete_world_activation().await.unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
            assert_eq!(client.conn.state, ClientState::EnteringWorld);
            assert_eq!(client.session.bytes_out, 0);
        }
    }

    #[test]
    fn activation_body_failure_is_scoped_to_the_current_player_instance() {
        let player = ClientPlayerIdentity {
            guid: Guid(0x5000_0001),
            instance_sequence: 1,
        };
        let mut coordinator = ClientCollisionCoordinator::new(Arc::new(FakeSource::default()));
        assert!(!coordinator.activation_body_ready(player).unwrap());
        coordinator.body_readiness = ClientBodyReadiness::Unavailable {
            player,
            cause: "missing setup".into(),
        };
        assert!(
            coordinator
                .activation_body_ready(player)
                .unwrap_err()
                .to_string()
                .contains("missing setup")
        );
        assert!(
            !coordinator
                .activation_body_ready(ClientPlayerIdentity {
                    instance_sequence: 2,
                    ..player
                })
                .unwrap()
        );
    }

    #[test]
    fn activation_placement_ready_accepts_unresolved_server_arrival_without_failing() {
        use holtburger_content::{
            ColliderScale, CollisionBall, CollisionShape, LandblockColliders, LandblockPlacement,
            LandblockTerrain, PlacedCollider, StaticColliderPlacement, TerrainCellDiagonals,
        };

        let source = Arc::new(FakeSource::default());
        let mut coordinator = ClientCollisionCoordinator::new(Arc::clone(&source));
        let owner = Guid(0x0007_ffff);
        let outdoor_cell = Guid(0x0007_0001);
        let pose = WorldPosition {
            landblock_id: outdoor_cell,
            coords: Vector3::new(90.0, 90.0, 0.0),
            rotation: Quaternion::identity(),
        };
        let terrain = TerrainCollisionSurface::from_terrain(&LandblockTerrain {
            grid_size: 9,
            tile_size: 24.0,
            height_indices: vec![0; 81],
            heights: vec![0.0; 81],
            terrain_samples: vec![0; 81],
            cell_diagonals: TerrainCellDiagonals::for_landblock(owner.0),
        })
        .unwrap();
        let blocker = PlacedCollider::new(
            Arc::new(CollisionShape::Ball(CollisionBall {
                center: pose.coords,
                radius: 5.0,
            })),
            LandblockPlacement {
                origin: Vector3::zero(),
                orientation: Quaternion::identity(),
            },
            ColliderScale::uniform(1.0).unwrap(),
            StaticColliderPlacement::OutdoorExplicit { source_index: 0 },
        )
        .unwrap();
        let interest = SimulationSceneInterest::prefetch_neighborhood(pose, 0).unwrap();
        let request = coordinator.residency.request_interest(interest).unwrap();
        coordinator
            .residency
            .publish(SimulationSceneBatchCompletion {
                content_source_generation: request.content_source_generation,
                request_revision: request.request_revision,
                outcomes: vec![SimulationSceneOwnerOutcome::Resident(
                    LandblockCollisionAsset {
                        landblock_id: owner.0,
                        terrain,
                        static_geometry: LandblockColliders::new(vec![blocker], Vec::new()),
                    },
                )],
            })
            .unwrap();

        let guid = Guid(0x5000_0001);
        let body_id = SpatialBodyId::LocalPlayer(guid);
        let mut world = WorldState::synthetic();
        world.seed_local_player_entity(guid, "Player", pose);
        facts(&mut world, guid);
        let demand = LocalPhysicalDemand {
            target: LocalTargetDemand::Retained,
            integration: LocalIntegrationDemand::Eligible,
        };
        let prepared = source
            .prepare_body(client_entity_body_facts(&world, guid).unwrap())
            .unwrap();
        let configuration =
            prepare_initial_configuration(&mut world, guid, prepared, demand, 1.0).unwrap();
        world
            .scene
            .set_dynamic_physical_body(
                body_id,
                Some(configuration),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();

        // Confirm the test fixture genuinely triggers `ArrivalPlacementUnresolvedError`.
        let raw_err = world
            .scene
            .settle_dynamic_body_placement(body_id, &coordinator.snapshot().scene)
            .unwrap_err();
        assert!(
            raw_err
                .downcast_ref::<holtburger_world::ArrivalPlacementUnresolvedError>()
                .is_some(),
            "expected ArrivalPlacementUnresolvedError, got {raw_err:?}"
        );

        // Resident owner with an unresolvable arrival pose must accept the server-authoritative
        // pose instead of tearing down the session.
        assert!(
            coordinator
                .activation_placement_ready(&mut world, body_id)
                .unwrap()
        );
        assert_eq!(world.scene.body(body_id).unwrap().pose, pose);

        // Missing/pending residency (`UnavailableOwner`) must still wait (`Ok(false)`).
        let pending_pose = WorldPosition {
            landblock_id: Guid(0x0008_0001),
            coords: Vector3::new(10.0, 10.0, 0.0),
            rotation: Quaternion::identity(),
        };
        world
            .scene
            .register_body(holtburger_world::SpatialBody::new(
                body_id,
                pending_pose,
                Instant::now(),
            ));
        let prepared_pending = source
            .prepare_body(client_entity_body_facts(&world, guid).unwrap())
            .unwrap();
        let configuration_pending =
            prepare_initial_configuration(&mut world, guid, prepared_pending, demand, 1.0).unwrap();
        world
            .scene
            .set_dynamic_physical_body(
                body_id,
                Some(configuration_pending),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
        assert!(
            !coordinator
                .activation_placement_ready(&mut world, body_id)
                .unwrap()
        );
    }

    #[tokio::test]
    async fn activation_waits_for_content_and_current_reveal_before_completing() {
        const DESTINATION_HEIGHT: f32 = 40.0;
        for cause in [
            ClientWorldActivationState::InitialEntry,
            ClientWorldActivationState::Teleport,
        ] {
            let mut client = build_test_client(ClientState::EnteringWorld);
            let guid = Guid(0x5000_0001);
            client
                .world
                .seed_local_player_entity(guid, "Player", position(0x2234_0001));
            facts(&mut client.world, guid);
            let forward =
                PlayerDriveIntent::ManualHeld(CharacterDrive::builder().run().forward().build());
            if cause == ClientWorldActivationState::Teleport {
                client
                    .movement
                    .enqueue_drive_intent(forward, Instant::now());
                client
                    .movement
                    .tick(Instant::now(), &mut client.world, &mut client.session)
                    .await
                    .unwrap();
                assert!(client.movement.has_active_manual_drive());
            }
            let capture = tempfile::NamedTempFile::new().unwrap();
            client
                .session
                .set_capture(capture.path().to_str().unwrap())
                .unwrap();
            let bytes_before_activation = client.session.bytes_out;
            client.requires_external_world_reveal = true;
            client.collision_coordinator =
                Some(ClientCollisionCoordinator::new(Arc::new(FakeSource {
                    terrain_height: Some(DESTINATION_HEIGHT),
                    ..FakeSource::default()
                })));
            client.start_world_activation(ClientWorldActivationState::Teleport, guid);
            let retired_generation = client.portal.activation.as_ref().unwrap().generation;
            client.start_world_activation(cause, guid);
            client
                .world
                .seed_local_player_entity(guid, "Player", position(0x1234_0001));
            facts(&mut client.world, guid);
            client.world.player.last_server_motion_style =
                Some(holtburger_protocol::messages::movement::MotionStance::NonCombat);
            client.world.player.teleport_sequence = 13;
            client.world.player.force_position_sequence = 17;
            client.world.player.server_control_sequence = 11;
            let mut events = client.subscribe_client_view_events();
            client
                .acknowledge_world_reveal(retired_generation)
                .await
                .unwrap();
            if cause == ClientWorldActivationState::Teleport {
                client.portal.activation.as_mut().unwrap().phase =
                    ClientWorldActivationPhase::TeleportDestinationInstalled;
            }
            client
                .start_camera(ClientCameraStartRequest {
                    player_guid: guid,
                    entity_generation: u64::from(
                        client.world.player_entity().unwrap().instance_sequence(),
                    ),
                    initial_reach: 4.5,
                    minimum_reach: 1.2,
                    maximum_reach: 8.0,
                    input_sequence: 0,
                    view_direction: [0.0, 0.0, -1.0],
                    cumulative_zoom_displacement: 0.0,
                    projection_revision: 1,
                    clearance_radius: 0.5,
                    mode: crate::ClientCameraMode::Boom,
                })
                .unwrap();
            client.try_complete_world_activation().await.unwrap();
            assert!(client.portal.activation.is_some());
            assert_eq!(client.session.bytes_out, bytes_before_activation);
            let coordinator = client.collision_coordinator.as_mut().unwrap();
            coordinator.observe(&mut client.world);
            wait_for_readiness(coordinator, &mut client.world, |ready| {
                matches!(ready, ClientBodyReadiness::Ready { .. })
            })
            .await;
            wait_for_scene_revision(coordinator, &mut client.world, 1).await;
            // Resident content permits camera settlement, but only the current reveal may activate.
            client.try_complete_world_activation().await.unwrap();
            assert!(client.portal.activation.is_some());
            let body = client
                .world
                .scene
                .body(SpatialBodyId::LocalPlayer(guid))
                .unwrap();
            let primary = body
                .physical
                .as_ref()
                .unwrap()
                .definition
                .spheres()
                .primary();
            assert_eq!(
                body.pose.coords.z + primary.center.z - primary.radius,
                DESTINATION_HEIGHT,
                "arrival must be resolved before camera/reveal activation"
            );
            assert_eq!(
                client.world.player_entity().unwrap().position.coords.z,
                0.0,
                "runtime placement must not rewrite server authority"
            );
            let generation = client.portal.activation.as_ref().unwrap().generation;
            client
                .acknowledge_world_reveal(retired_generation)
                .await
                .unwrap();
            assert!(client.portal.activation.is_some());
            assert_eq!(client.session.bytes_out, bytes_before_activation);
            client.acknowledge_world_reveal(generation).await.unwrap();
            assert!(client.portal.activation.is_none());
            assert_eq!(client.conn.state, ClientState::InWorld);
            assert!(client.session.bytes_out > 0);
            assert_eq!(
                client.housing_snapshot().refreshing,
                cause == ClientWorldActivationState::InitialEntry
            );
            let actions = captured_actions(&capture);
            let login_index = actions
                .iter()
                .position(|action| matches!(action, GameAction::LoginComplete(_)))
                .unwrap();
            let movement_packets: Vec<_> = actions
                .iter()
                .enumerate()
                .filter_map(|(index, action)| {
                    if let GameAction::MoveToState(packet) = action {
                        Some((index, packet))
                    } else {
                        None
                    }
                })
                .collect();
            if cause == ClientWorldActivationState::Teleport {
                let [(idle_index, idle)] = movement_packets.as_slice() else {
                    panic!("teleport must publish exactly one destination movement state");
                };
                assert!(*idle_index < login_index);
                assert_eq!(
                    idle.position,
                    client.world.local_player_runtime_pose().unwrap()
                );
                assert_eq!(
                    idle.position.landblock_coords(),
                    position(0x1234_0001).landblock_coords(),
                    "destination movement must use the new owner; outdoor cell follows accepted XY"
                );
                assert_eq!(
                    idle.teleport_sequence,
                    client.world.player.teleport_sequence
                );
                assert_eq!(
                    idle.force_position_sequence,
                    client.world.player.force_position_sequence
                );
                assert_eq!(
                    idle.server_control_sequence,
                    client.world.player.server_control_sequence
                );
                assert_eq!(
                    idle.instance_sequence,
                    client.world.player.instance_sequence
                );
                assert_eq!(
                    idle.raw_motion_state.current_style,
                    client
                        .world
                        .player
                        .last_server_motion_style
                        .map(|stance| stance as u32)
                );
                assert_eq!(idle.raw_motion_state.forward_command, None);
                assert_eq!(idle.raw_motion_state.sidestep_command, None);
                assert_eq!(idle.raw_motion_state.turn_command, None);
                assert!(!client.movement.has_active_manual_drive());
            } else {
                assert!(movement_packets.is_empty());
            }
            let completed_sequence = client.session.game_action_sequence;
            client.try_complete_world_activation().await.unwrap();
            assert_eq!(
                client.session.game_action_sequence, completed_sequence,
                "completed activation cannot query housing again"
            );
            assert_eq!(captured_actions(&capture).len(), actions.len());
            client
                .movement
                .enqueue_drive_intent(forward, Instant::now());
            client
                .movement
                .tick(Instant::now(), &mut client.world, &mut client.session)
                .await
                .unwrap();
            assert!(client.movement.has_active_manual_drive());
            assert!(
                matches!(captured_actions(&capture).last(), Some(GameAction::MoveToState(packet)) if packet.raw_motion_state.forward_command.is_some())
            );
            let mut snapshots = Vec::new();
            while let Ok(event) = events.try_recv() {
                if let crate::client::ClientViewEvent::ApplicationSnapshot(snapshot) = event {
                    snapshots.push(snapshot);
                }
            }
            if cause == ClientWorldActivationState::InitialEntry {
                assert_eq!(snapshots.len(), 1);
                assert_eq!(snapshots[0].local_player_guid, Some(guid));
                assert!(snapshots[0].housing.refreshing);
                assert_eq!(
                    snapshots[0].housing.home,
                    holtburger_world::housing::HomeKnowledge::Unqueried
                );
                assert_eq!(snapshots[0].entities.entities.len(), 1);
                assert_eq!(snapshots[0].entities.entities[0].guid, guid);
            } else {
                assert!(snapshots.is_empty());
            }
        }
    }

    #[tokio::test]
    async fn player_entity_override_survives_reconfiguration_and_rebuild_but_resets_at_logout() {
        let mut world = WorldState::synthetic();
        let guid = Guid(0x5000_0001);
        world.seed_local_player_entity(guid, "Player", position(0x1234_0001));
        facts(&mut world, guid);
        let mut coordinator = ClientCollisionCoordinator::new(Arc::new(FakeSource::default()));
        let id = SpatialBodyId::LocalPlayer(guid);
        assert!(world.scene.body(id).unwrap().physical.is_none());
        assert!(coordinator.set_entity_collision_disabled(&mut world, true));
        coordinator.observe(&mut world);
        wait_for_readiness(&mut coordinator, &mut world, |ready| {
            matches!(ready, ClientBodyReadiness::Ready { .. })
        })
        .await;
        let excluded = |world: &WorldState| {
            world
                .scene
                .body(id)
                .unwrap()
                .physical
                .as_ref()
                .unwrap()
                .collision_filter
                .excludes(holtburger_world::PhysicalCollisionExclusions::ENTITY_RESPONSE)
        };
        assert!(excluded(&world));
        // Changing the debug policy must not replace another owner's domain exclusion.
        let water = holtburger_world::PhysicalCollisionExclusions::ENTIRELY_WATER_BARRIER;
        assert!(
            world
                .scene
                .set_physical_collision_exclusion(id, water, true)
        );
        assert!(!coordinator.set_entity_collision_disabled(&mut world, false));
        assert!(!excluded(&world));
        assert!(
            world
                .scene
                .body(id)
                .unwrap()
                .physical
                .as_ref()
                .unwrap()
                .collision_filter
                .excludes(water)
        );
        assert!(coordinator.set_entity_collision_disabled(&mut world, true));
        let target = coordinator.body_target.clone().unwrap();
        assert!(reconfigure_local_player_body(
            &mut world,
            &target,
            &mut Vec::new()
        ));
        assert!(excluded(&world));
        coordinator.invalidate();
        coordinator.observe(&mut world);
        wait_for_readiness(&mut coordinator, &mut world, |ready| {
            matches!(ready, ClientBodyReadiness::Ready { .. })
        })
        .await;
        assert!(excluded(&world));
        assert!(
            world
                .scene
                .set_physical_collision_exclusion(id, water, true)
        );
        assert!(coordinator.reset_entity_collision_override(&mut world));
        assert!(!coordinator.reset_entity_collision_override(&mut world));
        assert!(!coordinator.entity_collision_disabled());
        assert!(!excluded(&world));
        assert!(
            world
                .scene
                .body(id)
                .unwrap()
                .physical
                .as_ref()
                .unwrap()
                .collision_filter
                .excludes(water)
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn exact_cell_motion_and_repeated_seam_crossing_avoid_reloading_collision() {
        let mut world = WorldState::synthetic();
        let guid = Guid(0x5000_0001);
        world.seed_local_player_entity(guid, "Player", position(0x1234_0001));
        facts(&mut world, guid);
        let source = Arc::new(FakeSource::default());
        let mut coordinator = ClientCollisionCoordinator::new(source.clone());
        coordinator.observe(&mut world);
        assert!(
            !coordinator
                .destination_scene_ready(Guid(0x1234_0001))
                .unwrap()
        );
        wait_for_readiness(&mut coordinator, &mut world, |readiness| {
            matches!(readiness, ClientBodyReadiness::Ready { .. })
        })
        .await;
        wait_for_scene_revision(&mut coordinator, &mut world, 1).await;
        assert!(
            coordinator
                .destination_scene_ready(Guid(0x1234_0001))
                .unwrap()
        );
        assert_eq!(source.loaded.lock().unwrap().len(), 9);
        assert_eq!(source.prepared.load(Ordering::SeqCst), 1);

        world.entities.get_mut(guid).unwrap().position.landblock_id = Guid(0x1234_0002);
        coordinator.observe(&mut world);
        let same_owner = coordinator.snapshot();
        assert_eq!(same_owner.revision, 1);
        assert_eq!(source.loaded.lock().unwrap().len(), 9);
        assert_eq!(source.prepared.load(Ordering::SeqCst), 1);

        world.entities.get_mut(guid).unwrap().position.landblock_id = Guid(0x1334_0001);
        coordinator.observe(&mut world);
        assert!(Arc::ptr_eq(&same_owner, &coordinator.snapshot()));
        wait_for_scene_revision(&mut coordinator, &mut world, 2).await;
        assert_eq!(source.loaded.lock().unwrap().len(), 12);
        assert_eq!(source.prepared.load(Ordering::SeqCst), 1);

        for owner in [0x1234_0001, 0x1334_0001, 0x1234_0001] {
            world.entities.get_mut(guid).unwrap().position.landblock_id = Guid(owner);
            coordinator.observe(&mut world);
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                while coordinator.scene_worker.is_some() {
                    coordinator.poll(&mut world, Instant::now());
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("classification should complete");
        }
        assert_eq!(coordinator.snapshot().revision, 2);
        assert_eq!(source.loaded.lock().unwrap().len(), 12);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dungeon_context_replaces_geographic_residency_and_outdoor_context_restores_it() {
        let mut world = WorldState::synthetic();
        let guid = Guid(0x5000_0001);
        world.seed_local_player_entity(guid, "Player", position(0x1234_0001));
        facts(&mut world, guid);
        let source = Arc::new(FakeSource::default());
        source.classes.lock().unwrap().insert(
            Guid(0x1235_ffff),
            Ok(Some(LandblockSceneClass::DungeonOnly)),
        );
        source.classes.lock().unwrap().insert(
            Guid(0x1236_ffff),
            Ok(Some(LandblockSceneClass::DungeonOnly)),
        );
        let mut coordinator = ClientCollisionCoordinator::new(source.clone());
        coordinator.observe(&mut world);
        wait_for_scene_revision(&mut coordinator, &mut world, 1).await;
        assert!(coordinator.residency.desired_interest().owners().len() > 1);
        for (revision, owner) in [(2, 0x1235_ffff), (3, 0x1236_ffff)] {
            world.entities.get_mut(guid).unwrap().position.landblock_id = Guid(owner);
            coordinator.invalidate();
            coordinator.observe(&mut world);
            wait_for_scene_revision(&mut coordinator, &mut world, revision).await;
            assert_eq!(
                coordinator.residency.desired_interest().owners(),
                &[Guid(owner)]
            );
            assert_eq!(coordinator.residency.availability().len(), 1);
        }
        world.entities.get_mut(guid).unwrap().position.landblock_id = Guid(0x1234_0001);
        coordinator.invalidate();
        coordinator.observe(&mut world);
        wait_for_scene_revision(&mut coordinator, &mut world, 4).await;
        assert!(coordinator.residency.desired_interest().owners().len() > 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn missing_or_failed_classification_never_requests_outdoor_collision() {
        for outcome in [Ok(None), Err("classification decode failed".to_string())] {
            let mut world = WorldState::synthetic();
            let guid = Guid(0x5000_0001);
            world.seed_local_player_entity(guid, "Player", position(0x1234_0001));
            facts(&mut world, guid);
            let source = Arc::new(FakeSource::default());
            source
                .classes
                .lock()
                .unwrap()
                .insert(Guid(0x1234_ffff), outcome);
            let mut coordinator = ClientCollisionCoordinator::new(source.clone());
            coordinator.observe(&mut world);
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                while coordinator.scene_worker.is_some() {
                    coordinator.poll(&mut world, Instant::now());
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert!(
                coordinator
                    .destination_scene_ready(Guid(0x1234_0001))
                    .is_err()
            );
            assert!(source.loaded.lock().unwrap().is_empty());
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn retired_classification_cannot_replace_a_new_owner_context() {
        let mut world = WorldState::synthetic();
        let guid = Guid(0x5000_0001);
        world.seed_local_player_entity(guid, "Player", position(0x1234_0001));
        facts(&mut world, guid);
        let source = Arc::new(FakeSource::default());
        source.classes.lock().unwrap().insert(
            Guid(0x4567_ffff),
            Ok(Some(LandblockSceneClass::DungeonOnly)),
        );
        let mut coordinator = ClientCollisionCoordinator::new(source);
        coordinator.observe(&mut world);
        let retired = coordinator.scene_generation;
        coordinator.invalidate();
        world.entities.get_mut(guid).unwrap().position.landblock_id = Guid(0x4567_0100);
        coordinator.observe(&mut world);
        coordinator
            .completion_tx
            .send(ClientSpatialCompletion::Context(
                ClientSceneContextCompletion {
                    generation: retired,
                    owner: Guid(0x1234_ffff),
                    result: Ok(LandblockSceneClass::OutdoorOnly),
                },
            ))
            .unwrap();
        wait_for_scene_revision(&mut coordinator, &mut world, 1).await;
        assert_eq!(
            coordinator.residency.desired_interest().owners(),
            &[Guid(0x4567_ffff)]
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn delayed_body_completion_installs_against_the_live_pose_and_scale() {
        let mut world = WorldState::synthetic();
        let guid = Guid(0x5000_0001);
        let requested = position(0x1234_0001);
        world.seed_local_player_entity(guid, "Player", requested);
        facts(&mut world, guid);
        world.entities.get_mut(guid).unwrap().flags =
            holtburger_common::properties::ObjectDescriptionFlag::PLAYER;
        let (started_tx, started_rx) = std::sync::mpsc::sync_channel(0);
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel(0);
        let source = Arc::new(FakeSource {
            body_gate: Mutex::new(Some(BodyGate {
                guid,
                started: started_tx,
                release: release_rx,
            })),
            ..FakeSource::default()
        });
        let mut coordinator = ClientCollisionCoordinator::new(source);
        coordinator.observe(&mut world);
        started_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("body preparation did not reach the test gate");

        let live = position(0x1234_0002);
        world.entities.get_mut(guid).unwrap().position = live;
        assert!(!world.set_local_player_runtime_pose(live).is_empty());
        world.entities.get_mut(guid).unwrap().set_property(
            holtburger_common::properties::PropertyUpdate::Int(
                holtburger_common::properties::PropertyInt::PlayerKillerStatus,
                4,
            ),
        );
        // The script may resolve while unit-body preparation is still in flight.
        world
            .apply_entity_script_scale(guid, 2.0, 0.0, 1.0)
            .unwrap();
        release_tx.send(()).unwrap();
        wait_for_readiness(&mut coordinator, &mut world, |readiness| {
            matches!(readiness, ClientBodyReadiness::Ready { .. })
        })
        .await;

        let body = world
            .scene
            .body(SpatialBodyId::LocalPlayer(guid))
            .expect("live local-player body must remain registered");
        assert_eq!(body.pose, live);
        assert_eq!(
            body.physical
                .as_ref()
                .unwrap()
                .definition
                .spheres()
                .primary()
                .radius,
            1.0
        );
        let physics = world.entities.get(guid).unwrap().physics.effective();
        let retained = body
            .physical
            .as_ref()
            .unwrap()
            .dynamic_configuration_for_state(physics, local_player_physical_demand(physics))
            .unwrap();
        assert_eq!(
            retained.definition().entity_collision.player_collision,
            holtburger_world::PlayerCollisionStatus::from_description(
                world.entities.get(guid).unwrap().flags
            ),
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn hydrated_zero_work_remote_becomes_target_only() {
        let mut world = WorldState::synthetic();
        let player_guid = Guid(0x5000_0001);
        let remote_guid = Guid(0x7000_0001);
        world.seed_local_player_entity(player_guid, "Player", position(0x1234_0001));
        facts(&mut world, player_guid);
        world.add_entity(holtburger_world::entity::Entity::new(
            remote_guid,
            "Remote".to_owned(),
            position(0x1234_0002),
        ));
        facts(&mut world, remote_guid);

        let source = Arc::new(FakeSource::default());
        let mut coordinator = ClientCollisionCoordinator::new(source.clone());
        let _ = coordinator.observe(&mut world);
        wait_for_physical_body(
            &mut coordinator,
            &mut world,
            SpatialBodyId::LocalPlayer(player_guid),
        )
        .await;
        let body_id = SpatialBodyId::Entity(remote_guid);
        wait_for_physical_body(&mut coordinator, &mut world, body_id).await;

        assert_eq!(source.prepared.load(Ordering::SeqCst), 2);
        assert!(
            !world
                .scene
                .scheduled_dynamic_entity_ids()
                .contains(&body_id)
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn remote_body_is_reprepared_after_hide_and_reveal_in_one_batch() {
        let mut world = WorldState::synthetic();
        let player = Guid(0x5000_0001);
        let remote = Guid(0x7000_0001);
        world.seed_local_player_entity(player, "Player", position(0x1234_0001));
        facts(&mut world, player);
        world.add_entity(holtburger_world::entity::Entity::new(
            remote,
            "Remote".to_owned(),
            position(0x1234_0001),
        ));
        facts(&mut world, remote);
        let source = Arc::new(FakeSource::default());
        let mut coordinator = ClientCollisionCoordinator::new(source);
        let id = SpatialBodyId::Entity(remote);
        coordinator.observe(&mut world);
        wait_for_physical_body(&mut coordinator, &mut world, id).await;
        let original = world
            .entities
            .get(remote)
            .unwrap()
            .physics
            .effective()
            .semantic;
        let instance = world.entities.get(remote).unwrap().instance_sequence();
        for (offset, state) in [(1, original | PhysicsState::HIDDEN), (2, original)] {
            world.handle_message(&holtburger_protocol::messages::GameMessage::SetState(
                Box::new(holtburger_protocol::messages::SetStateData {
                    guid: remote,
                    physics_state: state,
                    instance_sequence: instance,
                    state_sequence: offset,
                }),
            ));
        }
        assert!(world.scene.body(id).unwrap().physical.is_none());
        coordinator.observe(&mut world);
        assert!(matches!(
            coordinator.remote_bodies[&id].status,
            ClientRemoteBodyStatus::Pending | ClientRemoteBodyStatus::Preparing
        ));
        wait_for_physical_body(&mut coordinator, &mut world, id).await;
        assert_eq!(
            coordinator.remote_bodies[&id].status,
            ClientRemoteBodyStatus::Prepared
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn suppressed_zero_work_remote_never_requests_physical_preparation() {
        let mut world = WorldState::synthetic();
        let player_guid = Guid(0x5000_0001);
        let remote_guid = Guid(0x7000_0001);
        world.seed_local_player_entity(player_guid, "Player", position(0x1234_0001));
        facts(&mut world, player_guid);
        world.add_entity(holtburger_world::entity::Entity::new(
            remote_guid,
            "Remote".to_owned(),
            position(0x1234_0002),
        ));
        facts(&mut world, remote_guid);
        world
            .entities
            .get_mut(remote_guid)
            .unwrap()
            .physics
            .reconcile(holtburger_world::resolve_effective_entity_physics_state(
                PhysicsState::ETHEREAL | PhysicsState::IGNORE_COLLISIONS,
            ));

        let source = Arc::new(FakeSource::default());
        let mut coordinator = ClientCollisionCoordinator::new(source.clone());
        let _ = coordinator.observe(&mut world);
        wait_for_physical_body(
            &mut coordinator,
            &mut world,
            SpatialBodyId::LocalPlayer(player_guid),
        )
        .await;

        assert_eq!(source.prepared.load(Ordering::SeqCst), 1);
        assert!(
            world
                .scene
                .body(SpatialBodyId::Entity(remote_guid))
                .is_some_and(|body| body.physical.is_none())
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn vector_demand_promotes_and_demotes_with_no_content_reload() {
        let mut world = WorldState::synthetic();
        let player_guid = Guid(0x5000_0001);
        let remote_guid = Guid(0x7000_0001);
        world.seed_local_player_entity(player_guid, "Player", position(0x1234_0001));
        facts(&mut world, player_guid);
        world.add_entity(holtburger_world::entity::Entity::new(
            remote_guid,
            "Remote".to_owned(),
            position(0x1234_0002),
        ));
        facts(&mut world, remote_guid);

        let source = Arc::new(FakeSource::default());
        let mut coordinator = ClientCollisionCoordinator::new(source.clone());
        let _ = coordinator.observe(&mut world);
        let body_id = SpatialBodyId::Entity(remote_guid);
        wait_for_physical_body(
            &mut coordinator,
            &mut world,
            SpatialBodyId::LocalPlayer(player_guid),
        )
        .await;
        wait_for_physical_body(&mut coordinator, &mut world, body_id).await;
        assert!(
            !world
                .scene
                .scheduled_dynamic_entity_ids()
                .contains(&body_id)
        );
        let preparations = source.prepared.load(Ordering::SeqCst);

        world.entities.get_mut(remote_guid).unwrap().velocity = Vector3::new(1.0, 0.0, 0.0);
        let promoted = coordinator.observe(&mut world);
        assert!(
            world
                .scene
                .scheduled_dynamic_entity_ids()
                .contains(&body_id)
        );
        assert!(promoted.iter().any(
            |event| matches!(event, WorldEvent::RuntimeBodyChanged { body_id: changed } if *changed == body_id)
        ));
        assert_eq!(source.prepared.load(Ordering::SeqCst), preparations);

        world.entities.get_mut(remote_guid).unwrap().velocity = Vector3::zero();
        let _ = coordinator.observe(&mut world);
        assert!(
            !world
                .scene
                .scheduled_dynamic_entity_ids()
                .contains(&body_id)
        );
        assert!(world.scene.body(body_id).unwrap().physical.is_some());
        assert_eq!(source.prepared.load(Ordering::SeqCst), preparations);
    }

    #[tokio::test]
    async fn remote_completion_is_rejected_when_positive_demand_changed() {
        let mut world = WorldState::synthetic();
        let guid = Guid(0x7000_0001);
        world.add_entity(holtburger_world::entity::Entity::new(
            guid,
            "Remote".to_owned(),
            position(0x1234_0002),
        ));
        facts(&mut world, guid);
        let current = client_remote_body_target(&world, guid).unwrap();
        let stale = ClientPhysicalRemoteBodyTarget {
            demand: LocalPhysicalDemand {
                target: LocalTargetDemand::Retained,
                integration: LocalIntegrationDemand::Eligible,
            },
            ..current.clone()
        };
        let source = Arc::new(FakeSource::default());
        let physical = source.prepare_body(stale.facts.clone()).unwrap();
        let mut coordinator = ClientCollisionCoordinator::new(source.clone());
        coordinator.remote_bodies.insert(
            current.body_id,
            ClientRemoteBodyDemand {
                preparation: ClientRemoteBodyPreparation::Physical {
                    facts: current.facts,
                    source: source.clone(),
                },
                demand: current.demand,
                status: ClientRemoteBodyStatus::Unavailable,
            },
        );
        coordinator
            .completion_tx
            .send(ClientSpatialCompletion::RemoteBodies(
                ClientRemoteBodyCompletion {
                    generation: coordinator.remote_body_generation,
                    targets: vec![(
                        ClientRemoteBodyTarget {
                            body_id: stale.body_id,
                            demand: stale.demand,
                            preparation: ClientRemoteBodyPreparation::Physical {
                                facts: stale.facts,
                                source: source.clone(),
                            },
                        },
                        Ok(physical),
                    )],
                },
            ))
            .unwrap();

        let events = coordinator.poll(&mut world, Instant::now());

        assert!(events.is_empty());
        assert!(
            world
                .scene
                .body(SpatialBodyId::Entity(guid))
                .is_some_and(|body| body.physical.is_none())
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn incompatible_content_change_removes_stale_body_before_preparation() {
        let mut world = WorldState::synthetic();
        let player_guid = Guid(0x5000_0001);
        let remote_guid = Guid(0x7000_0001);
        world.seed_local_player_entity(player_guid, "Player", position(0x1234_0001));
        facts(&mut world, player_guid);
        world.add_entity(holtburger_world::entity::Entity::new(
            remote_guid,
            "Remote".to_owned(),
            position(0x1234_0002),
        ));
        facts(&mut world, remote_guid);

        let source = Arc::new(FakeSource::default());
        let mut coordinator = ClientCollisionCoordinator::new(source.clone());
        let _ = coordinator.observe(&mut world);
        let body_id = SpatialBodyId::Entity(remote_guid);
        wait_for_physical_body(&mut coordinator, &mut world, body_id).await;

        let (started_tx, started_rx) = std::sync::mpsc::sync_channel(0);
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel(0);
        *source.body_gate.lock().unwrap() = Some(BodyGate {
            guid: remote_guid,
            started: started_tx,
            release: release_rx,
        });
        world
            .entities
            .get_mut(remote_guid)
            .unwrap()
            .properties
            .set_did_prop(PropertyDataId::Setup, Guid(0x0200_0002));

        let events = coordinator.observe(&mut world);
        started_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("replacement preparation did not reach the test gate");
        assert!(world.scene.body(body_id).unwrap().physical.is_none());
        assert!(events.iter().any(
            |event| matches!(event, WorldEvent::RuntimeBodyChanged { body_id: changed } if *changed == body_id)
        ));

        release_tx.send(()).unwrap();
        wait_for_physical_body(&mut coordinator, &mut world, body_id).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn new_remote_demand_does_not_restart_in_flight_body_preparation() {
        let mut world = WorldState::synthetic();
        let player_guid = Guid(0x5000_0001);
        let first_guid = Guid(0x7000_0001);
        let second_guid = Guid(0x7000_0002);
        world.seed_local_player_entity(player_guid, "Player", position(0x1234_0001));
        facts(&mut world, player_guid);
        world.add_entity(holtburger_world::entity::Entity::new(
            first_guid,
            "First".to_owned(),
            position(0x1234_0002),
        ));
        facts(&mut world, first_guid);

        let (started_tx, started_rx) = std::sync::mpsc::sync_channel(0);
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel(0);
        let source = Arc::new(FakeSource {
            body_gate: Mutex::new(Some(BodyGate {
                guid: first_guid,
                started: started_tx,
                release: release_rx,
            })),
            ..FakeSource::default()
        });
        let mut coordinator = ClientCollisionCoordinator::new(source.clone());
        let _ = coordinator.observe(&mut world);
        started_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("first remote preparation did not reach the test gate");

        world.add_entity(holtburger_world::entity::Entity::new(
            second_guid,
            "Second".to_owned(),
            position(0x1234_0003),
        ));
        facts(&mut world, second_guid);
        // Scale is instance state, not a reason to restart unit-geometry preparation.
        world
            .apply_entity_script_scale(first_guid, 2.0, 0.0, 1.0)
            .unwrap();
        let _ = coordinator.observe(&mut world);
        release_tx.send(()).unwrap();

        wait_for_physical_body(
            &mut coordinator,
            &mut world,
            SpatialBodyId::Entity(first_guid),
        )
        .await;
        wait_for_physical_body(
            &mut coordinator,
            &mut world,
            SpatialBodyId::Entity(second_guid),
        )
        .await;
        wait_for_physical_body(
            &mut coordinator,
            &mut world,
            SpatialBodyId::LocalPlayer(player_guid),
        )
        .await;
        let installed_radius = |world: &WorldState| {
            world
                .scene
                .body(SpatialBodyId::Entity(first_guid))
                .unwrap()
                .physical
                .as_ref()
                .unwrap()
                .definition
                .spheres()
                .primary()
                .radius
        };
        assert_eq!(installed_radius(&world), 1.0);
        world
            .apply_entity_script_scale(first_guid, 3.0, 0.0, 2.0)
            .unwrap();
        assert_eq!(installed_radius(&world), 1.5);
        let _ = coordinator.observe(&mut world);
        assert_eq!(source.prepared.load(Ordering::SeqCst), 3);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn runtime_env_cell_change_projects_membership_for_the_new_resident_cell() {
        let mut world = WorldState::synthetic();
        let guid = Guid(0x5000_0001);
        let initial = position(0x1234_0101);
        world.seed_local_player_entity(guid, "Player", initial);
        facts(&mut world, guid);
        let mut coordinator = ClientCollisionCoordinator::new(Arc::new(FakeSource::default()));
        coordinator.observe(&mut world);
        wait_for_readiness(&mut coordinator, &mut world, |readiness| {
            matches!(readiness, ClientBodyReadiness::Ready { .. })
        })
        .await;

        let destination = position(0x1234_0102);
        assert!(!world.set_local_player_runtime_pose(destination).is_empty());
        let projected =
            crate::client::dynamic_entity_view::project_client_dynamic_entity(&world, guid)
                .unwrap()
                .expect("placed player");
        let crate::DynamicEntityPlacementView::World {
            pose,
            spatial_membership,
            ..
        } = projected.placement
        else {
            panic!("local player must retain world placement")
        };
        assert_eq!(pose, destination);
        assert!(!spatial_membership.reaches_outdoors);
        assert_eq!(
            spatial_membership.reached_env_cell_ids,
            [destination.landblock_id]
        );
        let body = world.scene.body(SpatialBodyId::LocalPlayer(guid)).unwrap();
        assert_eq!(body.authoritative_pose(), Some(initial));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stale_completion_is_discarded_after_residency_replacement() {
        let mut world = WorldState::synthetic();
        let guid = Guid(0x5000_0001);
        world.seed_local_player_entity(guid, "Player", position(0x1234_0001));
        facts(&mut world, guid);
        let source = Arc::new(FakeSource::default());
        let mut coordinator = ClientCollisionCoordinator::new(source);
        coordinator.observe(&mut world);

        world.entities.get_mut(guid).unwrap().position.landblock_id = Guid(0x1235_0001);
        coordinator.observe(&mut world);
        wait_for_readiness(&mut coordinator, &mut world, |readiness| {
            matches!(readiness, ClientBodyReadiness::Ready { player } if player.guid == guid)
        })
        .await;
        assert!(
            world
                .scene
                .body(SpatialBodyId::LocalPlayer(guid))
                .unwrap()
                .physical
                .is_some()
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn missing_collision_is_explicit_unavailable_state() {
        let mut world = WorldState::synthetic();
        let guid = Guid(0x5000_0001);
        world.seed_local_player_entity(guid, "Player", position(0x1234_0001));
        facts(&mut world, guid);
        let source = Arc::new(FakeSource::default());
        source.missing.lock().unwrap().push(0x1233_ffff);
        let mut coordinator = ClientCollisionCoordinator::new(source);
        coordinator.observe(&mut world);
        wait_for_readiness(&mut coordinator, &mut world, |readiness| {
            matches!(readiness, ClientBodyReadiness::Ready { .. })
        })
        .await;
        wait_for_scene_revision(&mut coordinator, &mut world, 1).await;
        let snapshot = coordinator.snapshot();
        assert!(matches!(
            snapshot.availability.get(&Guid(0x1233_ffff)),
            Some(crate::SimulationSceneOwnerAvailability::Absent)
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn physical_membership_is_installed_from_the_matching_runtime_pose() {
        let mut world = WorldState::synthetic();
        let guid = Guid(0x5000_0001);
        let runtime_pose = position(0x7c65_0032);
        let authoritative_destination = position(0x01d9_0100);
        world.seed_local_player_entity(guid, "Player", runtime_pose);
        facts(&mut world, guid);
        let _ = world.set_local_player_runtime_pose(runtime_pose);
        let _ = world.set_player_position(authoritative_destination);
        assert_eq!(world.local_player_runtime_pose(), Some(runtime_pose));

        let source = Arc::new(FakeSource::default());
        let mut coordinator = ClientCollisionCoordinator::new(source);
        coordinator.observe(&mut world);
        wait_for_readiness(&mut coordinator, &mut world, |readiness| {
            matches!(readiness, ClientBodyReadiness::Ready { .. })
        })
        .await;

        let body = world
            .scene
            .body(SpatialBodyId::LocalPlayer(guid))
            .expect("seeded player should retain a runtime body");
        assert_eq!(body.pose, runtime_pose);
        assert_eq!(
            body.spatial_membership(),
            holtburger_world::SpatialMembership::outdoor()
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn invalidation_discards_a_completion_after_disconnect_or_teleport() {
        let mut world = WorldState::synthetic();
        let guid = Guid(0x5000_0001);
        world.seed_local_player_entity(guid, "Player", position(0x1234_0001));
        facts(&mut world, guid);
        let source = Arc::new(FakeSource::default());
        let mut coordinator = ClientCollisionCoordinator::new(source);
        coordinator.observe(&mut world);
        coordinator.invalidate();
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        let events = coordinator.poll(&mut world, Instant::now());

        assert!(events.is_empty());
        assert_eq!(coordinator.body_readiness(), ClientBodyReadiness::Waiting);
        assert_eq!(coordinator.snapshot().revision, 0);
        assert!(
            world
                .scene
                .body(SpatialBodyId::LocalPlayer(guid))
                .unwrap()
                .physical
                .is_none()
        );
    }

    #[test]
    fn player_body_facts_reject_unhydrated_identity_without_substitution() {
        let mut world = WorldState::synthetic();
        let guid = Guid(0x5000_0001);
        world.seed_local_player_entity(guid, "Player", position(0x1234_0001));
        assert_eq!(
            client_player_body_facts(&world),
            Err(ClientEntityBodyFactsError::MissingWcid)
        );

        facts(&mut world, guid);
        world
            .entities
            .get_mut(guid)
            .unwrap()
            .properties
            .dids
            .0
            .remove(&PropertyDataId::Setup);
        assert_eq!(
            client_player_body_facts(&world),
            Err(ClientEntityBodyFactsError::MissingSetup)
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn quiet_observe_remote_bodies_is_noop_and_entity_delta_reconciles_removal() {
        let mut world = WorldState::synthetic();
        let player_guid = Guid(0x5000_0001);
        let remote_guid = Guid(0x7000_0001);
        world.seed_local_player_entity(player_guid, "Player", position(0x1234_0001));
        facts(&mut world, player_guid);
        world.add_entity(holtburger_world::entity::Entity::new(
            remote_guid,
            "Remote".to_owned(),
            position(0x1234_0002),
        ));
        facts(&mut world, remote_guid);

        let source = Arc::new(FakeSource::default());
        let mut coordinator = ClientCollisionCoordinator::new(source);
        let _ = coordinator.observe(&mut world);
        let player_body_id = SpatialBodyId::LocalPlayer(player_guid);
        let body_id = SpatialBodyId::Entity(remote_guid);
        wait_for_physical_body(&mut coordinator, &mut world, player_body_id).await;
        wait_for_physical_body(&mut coordinator, &mut world, body_id).await;
        let _ = coordinator.observe(&mut world);

        assert_eq!(
            world.observation_changes_since(
                coordinator
                    .remote_observation_cursor
                    .as_ref()
                    .expect("remote observation cursor should be recorded")
            ),
            holtburger_world::WorldObservationChanges::UpToDate
        );
        assert!(!coordinator.remote_bodies_may_have_pending);

        let quiet_events = coordinator.observe_remote_bodies(&mut world);
        assert!(quiet_events.is_empty());
        assert!(coordinator.remote_bodies.contains_key(&body_id));

        world
            .entities
            .get_mut(remote_guid)
            .unwrap()
            .properties
            .dids
            .0
            .remove(&PropertyDataId::Setup);
        let delta_events = coordinator.observe_remote_bodies(&mut world);
        assert!(!delta_events.is_empty());
        assert!(!coordinator.remote_bodies.contains_key(&body_id));
        assert!(
            world
                .scene
                .body(body_id)
                .is_some_and(|body| body.physical.is_none())
        );
        assert_eq!(
            world.observation_changes_since(
                coordinator
                    .remote_observation_cursor
                    .as_ref()
                    .expect("remote observation cursor should advance")
            ),
            holtburger_world::WorldObservationChanges::UpToDate
        );

        // Retiring the character replaces the underlying stores at revision 0; a non-invalidated
        // coordinator cursor must detect the store lineage change and clear stale remote demand.
        world.add_entity(holtburger_world::entity::Entity::new(
            remote_guid,
            "Remote2".to_owned(),
            position(0x1234_0002),
        ));
        facts(&mut world, remote_guid);
        let _ = coordinator.observe(&mut world);
        wait_for_physical_body(&mut coordinator, &mut world, body_id).await;
        let _ = coordinator.observe(&mut world);
        assert!(coordinator.remote_bodies.contains_key(&body_id));

        world.retire_character();
        let _ = coordinator.observe_remote_bodies(&mut world);
        assert!(coordinator.remote_bodies.is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn skipped_remote_body_completion_resets_preparing_to_pending_for_quiet_retry() {
        let mut world = WorldState::synthetic();
        let player_guid = Guid(0x5000_0001);
        let remote_guid = Guid(0x7000_0001);
        let remote_pos = position(0x1234_0002);
        world.seed_local_player_entity(player_guid, "Player", position(0x1234_0001));
        facts(&mut world, player_guid);
        world.add_entity(holtburger_world::entity::Entity::new(
            remote_guid,
            "Remote".to_owned(),
            remote_pos,
        ));
        facts(&mut world, remote_guid);

        let source = Arc::new(FakeSource::default());
        let mut coordinator = ClientCollisionCoordinator::new(source);
        let body_id = SpatialBodyId::Entity(remote_guid);
        let _ = coordinator.observe(&mut world);
        assert!(coordinator.remote_body_worker.is_some());

        // Remove the scene body immediately before any `poll` drains the worker so installation
        // deterministically hits the missing-body guard while `world.entities` still matches.
        let saved_body = world
            .scene
            .remove_body(body_id)
            .expect("remote scene body should exist before removal");
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        while coordinator.remote_body_worker.is_some() {
            let _ = coordinator.poll(&mut world, Instant::now());
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for remote worker completion"
            );
            tokio::task::yield_now().await;
        }

        assert_eq!(
            coordinator.remote_bodies.get(&body_id).map(|d| d.status),
            Some(ClientRemoteBodyStatus::Pending)
        );
        assert!(coordinator.remote_bodies_may_have_pending);

        // Restore the scene body and advance our observation cursor past the restore so the next
        // `observe` is completely quiet (`UpToDate`), verifying the pending retry still launches.
        world.scene.register_body(saved_body);
        coordinator.remote_observation_cursor = Some(world.observation_cursor());
        let _ = coordinator.observe(&mut world);
        wait_for_physical_body(&mut coordinator, &mut world, body_id).await;
    }
}
