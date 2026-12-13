//! Authoritative world-state crate for the client.
//!
//! Ownership is split three ways:
//! - [`player`] owns the session-local player model and player-specific mutation helpers.
//! - [`state`] owns [`WorldState`](crate::state::WorldState), entity/spatial invariants, and
//!   world-facing mutation helpers.
//! - [`handlers`] owns feature-based protocol orchestration that translates decoded messages into
//!   narrow state mutations plus [`WorldEvent`] emission.

pub mod attachment;
pub mod book;
pub mod bootstrap;
pub mod context;
pub mod crafting;
pub mod currency;
pub mod damage;
pub mod dirty_log;
pub mod enchantments;
pub mod entity;
pub mod entity_appearance;
pub mod entity_classification;
pub mod entity_facts;
pub mod entity_physics;
mod entity_public_description;
pub mod entity_scale;
pub mod equipment;
pub mod events;
pub mod handlers;
pub mod housing;
pub mod hydration;
mod identify;
pub mod inspection;
pub mod interaction;
pub mod item_cooldowns;
pub mod item_progression;
pub mod item_use;
pub mod magic;
pub mod motion;
pub mod player;
pub mod progression;
pub mod projectile_supply;
pub mod selection;
pub mod spatial;
pub mod spell;
pub mod stat_breakdown;
pub mod state;
pub mod stats;
pub mod summon;
pub mod vendor;

pub use self::state::{WorldObservationChanges, WorldObservationCursor, WorldState};
pub use attachment::{AttachmentError, EntityPlacement, EntityPlacementIntent, PhysicsAttachment};
pub use bootstrap::WorldBootstrap;
pub use entity::RARE_ICON_UNDERLAY_DID;
pub use entity_appearance::{
    EntityAppearance, EntityPartChange, EntitySubPalette, EntityTextureChange, HeldItemPlacement,
    PaintedWieldedItem, WieldedItemClassification, WieldedItemClassificationError,
    WieldedItemSlotFacts, classify_wielded_item,
};
pub use entity_physics::{
    DEFAULT_ENTITY_PHYSICS_STATE, EffectiveEntityPhysicsState, EntityCollisionParticipation,
    EntityCollisionReportPolicy, EntityContactInteraction, EntityDynamicCollisionPolicy,
    EntityIntegrationEligibility, EntityMotionPolicy, EntityPhysicsPresentation,
    EntityPhysicsResponse, EntityPhysicsRuntimeState, EntityPhysicsSetupFacts,
    EntityPhysicsStateInput, EntityPhysicsStateOverrides, EntityPresentationChange,
    LocalIntegrationDemand, LocalPhysicalDemand, LocalTargetDemand, PlayerCollisionStatus,
    calculate_effective_entity_physics_state, resolve_effective_entity_physics_state,
};
pub use entity_scale::{EntityScaleError, EntityScaleState, EntityScaleUpdate};
pub use events::{FellowshipActivity, WorldEvent};
pub use motion::{authored_grounded_actuation, grounded_character_actuation};
pub use selection::{SelectionEnvelope, SelectionEnvelopeError, SelectionGeometry};
pub use spatial::{
    AcceptedBodyMotion, AuthoritativeBodyVectors, AuthoritativePoseEffect,
    AuthoritativePoseResetCause, AvailableEntitySelectionCandidates, CellPortalTopology,
    CellTopology, CellTransitRequest, ChildSpatialBody, ChildSpatialBodyDefinition,
    ChildSpatialBodyDefinitionError, ChildSpatialBodyWaypoint, ClassifiedCellPortal,
    ClassifiedCellTopology, CollisionOwnerProof, CollisionQueryError, CollisionQueryPolicy,
    CollisionReportClassification, CollisionReportContact, CollisionReportOutcome,
    CollisionReportPhase, CollisionReportSource, CollisionReportTouch, CollisionScene,
    CollisionSceneUpdateError, CollisionSurfaceRayHit, ContactBodyPath, ContactBodyUpdate,
    ContactCollectionUpdate, ContactImpactPoint, ContactMobility, ContactMotionSegment,
    ContactState, ContactStepActuation, DYNAMIC_DOOR_RAY_HEIGHT, DYNAMIC_DOOR_RAY_RADIUS,
    DynamicBodyCollisionDefinition, DynamicBodyKinematics, DynamicBodyPhysicsStateChange,
    DynamicBodyRelocationOutcome, DynamicEntityBodyOutcome, DynamicEntityBodyTick,
    DynamicEntityCollectionCoverageRejection, DynamicEntityCollectionTick,
    DynamicPhysicalBodyConfiguration, DynamicPhysicalBodyConfigurationError,
    DynamicPhysicalBodyDefinition, EdgeProtection, EntityCollisionProof, EntityCollisionSnapshot,
    EntityContactResponse, EntitySelectionCandidateResult, EntitySelectionQueryError,
    EntitySelectionRayRequest, EntitySelectionUnavailable, EntitySurfaceRayHit,
    FallbackDoorObstacle, ForwardObstruction, ForwardObstructionKind, FreeSphereSettleConfig,
    FreeSphereSettleOutcome, FreeSphereState, GroundState, GroundSupport, GroundedBodyActuation,
    GroundedBodySpheres, GroundedConfig, GroundedContactState, GroundedLaunch, GroundedObstruction,
    GroundedObstructionRequest, GroundedSphere, HardEntityShape, HardSphereSweep,
    HardSphereSweepHit, IncrementalStaticSeparationOutcome, IndoorPathFailureReason,
    IndoorPathRequest, IndoorPathResult, MAX_PATH_WAYPOINTS, MOBILE_CONTACT_ANGULAR_CHORDS,
    MOBILE_CONTACT_CORRECTION_FRACTION, MOBILE_CONTACT_CORRECTION_TRAVEL_RADIUS_RATIO,
    MOBILE_CONTACT_HARD_SLIDE_PASSES, MOBILE_CONTACT_PASSES, MOBILE_CONTACT_TICK_SECONDS,
    MOBILE_CONTACT_TOLERANCE_METERS, MOBILE_CONTACT_TOLERANCE_RADIUS_RATIO, MobileContactBody,
    MobileContactChange, MobileContactResponse, MotionWaypoint, MotionWaypointPlacement,
    MovementObstructionRequest, MovementRestrictionRequest, OutdoorAvoidZone,
    OutdoorPathFailureReason, OutdoorPathRequest, OutdoorPathResult, OutdoorTerrainSample,
    PASSIVE_MOTOR_ACCELERATION, PASSIVE_MOTOR_BRAKING, PHYSICAL_RETURN_GAIN, PathDoorObstacle,
    PathSolidObstacle, PhysicalBodyActuation, PhysicalBodyActuationError, PhysicalBodyDefinition,
    PhysicalBodyDefinitionError, PhysicalBodyInput, PhysicalBodyMotion, PhysicalBodyParticipation,
    PhysicalBodyReconfiguration, PhysicalBodyReconfigurationOutcome, PhysicalBodyResponsePolicy,
    PhysicalBodyResponsePolicyError, PhysicalBodyResponseState, PhysicalBodySceneResidency,
    PhysicalBodyState, PhysicalBodyTickResult, PhysicalCollisionExclusions,
    PhysicalCollisionFilter, PhysicalElasticity, PhysicalFriction, PhysicalReferenceInput,
    PhysicalRestitution, PhysicalSphereSet, PhysicalSurfaceMotion, PlacedMotionLeg,
    PlacedMotionPath, PlacedMotionPathRequest, PlacedMotionPoint, PlacementRecovery,
    PlacementRequest, PlacementRestrictionRequest, PointPlacement, PortalTraversalKind,
    PreparedBodyMovement, PreparedEntityBspPart, PreparedEntityTargetGeometry,
    RETAIL_AIRBORNE_STEP_DOWN_HEIGHT, RETAIL_GROUNDED_STEP_DOWN_M, RETAIL_GROUNDED_STEP_UP_M,
    RETAIL_LANDING_NORMAL_Z, RETAIL_WALKABLE_NORMAL_Z, RetainedBodyKinematics,
    RuntimeBodyAdvanceKind, RuntimeBodyResetCause, RuntimeSpatialBodyView,
    SelfPlayerDriveProjectionState, SolidDoorPartition, SolveBodyInput, SolvedBodyKinematics,
    SpatialBody, SpatialBodyEvent, SpatialBodyId, SpatialEntitySample, SpatialMembership,
    SpatialSampleMode, SpatialSamplingConfig, SpatialSamplingState, SpatialScene, SphereSweep,
    StaticContact, StaticSphereSweepHit, StaticSphereSweepRequest, StaticSurfaceRayHit,
    StaticSurfaceRayRequest, StickyBodyTarget, SupportContact, SupportFeature, SupportRequest,
    SupportSource, SupportedBodyMotion, UncoveredCollisionQuery, WalkableSurfacePad,
    WalkableSurfacesRequest, WalkableSurfacesResult, admit_physical_duration,
    advance_body_contact_collection, advance_body_contacts, advance_body_kinematics,
    classify_cell_topology, diagnose_forward_obstruction, gate_authored_offset,
    physical_body_scene_residency, project_pose_forward_distance, ray_intersects_vertical_cylinder,
    resolve_mobile_contact, resolve_physical_body_cell, settle_free_sphere,
    settle_free_sphere_with_policy,
};
pub use state::{
    AuthoredBodyMotionTick, AuthoredMotionDriveError, BodyProjectionResolver,
    MotionCommandKinematics, MotionTableMovementProfile, PlayerMotionTableLookupError,
    PlayerMotionTableResolution, PlayerMotionTableSource, RequiredSelfMovementKinematics,
    SelfMovementCapabilities, SelfMovementCapabilitiesError, SelfMovementKinematics,
    SelfMovementKinematicsError,
};
pub use state::{ResolvedScenePlacement, ScenePlacementError, UnresolvedScenePlacement};

#[cfg(feature = "physics-profiling")]
pub use spatial::{PhysicsWork, take_physics_work};
