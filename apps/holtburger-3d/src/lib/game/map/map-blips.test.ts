import { MAP_MINIMUM_VIEW_DIAMETER } from "./map-appearance";
import { describe, expect, it } from "vitest";
import { OUTDOOR_LANDBLOCK_WORLD_SIZE } from "../landblocks";
import { Mat4 } from "../math/types";
import type { DynamicEntityView } from "../runtime/dynamic-entity-feed";
import type { ScenePlacement } from "../scene";
import { type MapBlip, type MapEntity, selectMapBlips } from "./map-blips";
import { type MapViewParameters, projectMapView } from "./map-view";

/** Landblock (1, 1): world origin x = 192, z = -192. */
const LANDBLOCK = "0x0101ffff";

function entity(
	overrides: {
		readonly guid?: number;
		readonly localX?: number;
		readonly localY?: number;
		readonly localZ?: number;
		readonly mapCategory?: DynamicEntityView["presentation"]["radar"]["category"];
		readonly behavior?:
			"ShowNever" | "ShowMovement" | "ShowAttacking" | "ShowAlways" | null;
		readonly hidden?: boolean;
		readonly noDraw?: boolean;
	} = {},
): MapEntity {
	const transform = Mat4.identity();
	transform.m41 = overrides.localX ?? 0;
	transform.m42 = overrides.localY ?? 0;
	transform.m43 = overrides.localZ ?? 0;
	return {
		sidewaysSpan: { minX: -2, maxX: 2, z: 0 },
		placement: {
			envCellId: null,
			landblockId: LANDBLOCK,
			localTransform: transform,
		} as ScenePlacement,
		view: {
			identity: { guid: overrides.guid ?? 1, wcid: 42 },
			display: { name: "Drudge", level: null },
			presentation: {
				entityClass: "other",
				radar: {
					category: overrides.mapCategory ?? "mob",
					behavior:
						overrides.behavior === undefined
							? "ShowAlways"
							: overrides.behavior,
				},
			},
			physics: {
				hidden: overrides.hidden ?? false,
				noDraw: overrides.noDraw ?? false,
			},
		} as unknown as DynamicEntityView,
	};
}

function view(): MapViewParameters {
	return {
		anchor: {
			headingRadians: 0,
			residency: null,
			// Centred on the landblock's own origin corner.
			worldX: OUTDOOR_LANDBLOCK_WORLD_SIZE,
			worldY: 0,
			worldZ: -OUTDOOR_LANDBLOCK_WORLD_SIZE,
		},
		center: {
			worldX: OUTDOOR_LANDBLOCK_WORLD_SIZE,
			worldZ: -OUTDOOR_LANDBLOCK_WORLD_SIZE,
		},
		orientation: "heading-up",
		viewDiameter: OUTDOOR_LANDBLOCK_WORLD_SIZE,
	};
}

function blips(
	entities: Iterable<MapEntity>,
	parameters: MapViewParameters,
	controlledEntityGuid: number | null,
): readonly MapBlip[] {
	return selectMapBlips(
		entities,
		projectMapView(parameters, 256, 256),
		controlledEntityGuid,
		new Set(),
	);
}

describe("selectMapBlips", () => {
	it.each(["useable", "own-corpse"] as const)(
		"admits %s landmarks with distinct icons while respecting physics visibility",
		(category) => {
			const select = (
				entities: MapEntity[],
				controlled: number | null,
				alerts: ReadonlySet<number>,
			) =>
				selectMapBlips(
					entities,
					projectMapView(view(), 256, 256),
					controlled,
					alerts,
					() => category,
				);
			expect(
				select([entity({ behavior: "ShowNever" })], null, new Set())[0],
			).toMatchObject({ span: null, appearance: { category } });
			expect(select([entity({ hidden: true })], null, new Set())).toEqual([]);
			expect(select([entity({ noDraw: true })], null, new Set())).toEqual([]);
			expect(
				select(
					[entity({ localX: OUTDOOR_LANDBLOCK_WORLD_SIZE * 2 })],
					null,
					new Set(),
				),
			).toEqual([]);
			expect(select([entity()], 1, new Set([1]))[0]?.appearance.category).toBe(
				"controlled",
			);
			expect(
				select([entity()], null, new Set([1]))[0]?.appearance.category,
			).toBe("alert");
		},
	);
	it.each([
		"mob",
		"npc",
		"player",
		"portal",
		"lifestone",
		"door",
		"door-no-direct-use",
		"switch",
		"other",
	] as const)(
		"replaces matched %s markers with one alert point regardless of radar visibility",
		(mapCategory) => {
			const result = selectMapBlips(
				[
					entity({
						mapCategory,
						behavior: "ShowNever",
						hidden: true,
						noDraw: true,
					}),
				],
				projectMapView(view(), 256, 256),
				null,
				new Set([1]),
			);
			expect(result).toHaveLength(1);
			expect(result[0]).toMatchObject({
				guid: 1,
				span: null,
				appearance: { category: "alert" },
			});
		},
	);
	it("keeps alert markers within map extent and preserves the controlled arrow", () => {
		const result = selectMapBlips(
			[
				entity({ guid: 1, behavior: "ShowNever" }),
				entity({ guid: 2, localX: OUTDOOR_LANDBLOCK_WORLD_SIZE * 2 }),
			],
			projectMapView(view(), 256, 256),
			1,
			new Set([1, 2]),
		);
		expect(result).toHaveLength(1);
		expect(result[0]?.appearance.category).toBe("controlled");
	});
	it("places an entity from its live scene placement", () => {
		// Half a radius east and half a radius north of the landblock origin; north is -Z, so the
		// blip lands up and to the right.
		const selected = blips([entity({ localX: 96, localZ: -96 })], view(), null);

		expect(selected).toHaveLength(1);
		expect(selected[0]?.clipX).toBeCloseTo(1);
		expect(selected[0]?.clipY).toBeCloseTo(1);
		expect(selected[0]?.appearance).toEqual({
			category: "mob",
			heightOffsetMeters: 0,
		});
	});

	it("retains entity height relative to the map anchor", () => {
		const selected = blips(
			[entity({ localY: 18 })],
			{
				...view(),
				anchor: { ...view().anchor, worldY: 5 },
			},
			null,
		);

		expect(selected[0]?.appearance).toEqual({
			category: "mob",
			heightOffsetMeters: 13,
		});
	});

	it("distinguishes semantic categories that share one authored radar color", () => {
		const selected = blips(
			[
				entity({ guid: 1, mapCategory: "player" }),
				entity({ guid: 2, mapCategory: "npc" }),
				entity({ guid: 3, mapCategory: "lifestone" }),
			],
			view(),
			null,
		);

		expect(selected.map((blip) => blip.appearance.category)).toEqual([
			"player",
			"npc",
			"lifestone",
		]);
	});

	it("marks the controlled entity with its screen-relative heading", () => {
		const controlled = entity({ behavior: "ShowNever", hidden: true });

		const selected = blips([controlled], view(), 1);

		expect(selected).toHaveLength(1);
		expect(selected[0]).toMatchObject({
			appearance: { category: "controlled" },
			guid: 1,
			name: "Drudge",
		});
		const appearance = selected[0]?.appearance;
		expect(appearance?.category).toBe("controlled");
		if (appearance?.category === "controlled") {
			expect(appearance.headingRadians).toBeCloseTo(0);
		}
	});

	it("rotates the controlled arrow to its true compass heading when north-up", () => {
		const controlled = entity({ behavior: "ShowNever", hidden: true });
		// Forward is negated column 3: facing east means local Z points west (-X).
		controlled.placement.localTransform.m31 = -1;
		controlled.placement.localTransform.m33 = 0;

		const northUpView: MapViewParameters = {
			...view(),
			anchor: { ...view().anchor, headingRadians: Math.PI / 2 },
			orientation: "north-up",
		};
		const selected = blips([controlled], northUpView, 1);
		const appearance = selected[0]?.appearance;
		expect(appearance?.category).toBe("controlled");
		if (appearance?.category === "controlled") {
			expect(appearance.headingRadians).toBeCloseTo(Math.PI / 2);
		}
	});

	it.each(["ShowMovement", "ShowAttacking", "ShowAlways"] as const)(
		"honours retail's unconditional %s radar behaviour",
		(behavior) => {
			expect(blips([entity({ behavior })], view(), null)).toHaveLength(1);
		},
	);

	it.each([null, "ShowNever"] as const)(
		"hides retail radar behaviour %s",
		(behavior) => {
			expect(blips([entity({ behavior })], view(), null)).toHaveLength(0);
		},
	);

	it("skips hidden entities", () => {
		expect(blips([entity({ hidden: true })], view(), null)).toHaveLength(0);
	});

	it("drops entities outside the visible extent", () => {
		expect(blips([entity({ localX: 500 })], view(), null)).toHaveLength(0);
	});
});

describe("interactable map landmarks", () => {
	for (const mapCategory of ["door", "door-no-direct-use", "switch"] as const) {
		it(`${mapCategory} bypasses radar behavior while respecting visibility`, () => {
			for (const behavior of [null, "ShowNever"] as const) {
				expect(
					blips([entity({ mapCategory, behavior })], view(), null)[0]
						?.appearance.category,
				).toBe(mapCategory);
				expect(
					blips(
						[entity({ mapCategory, behavior, hidden: true })],
						view(),
						null,
					),
				).toHaveLength(0);
				expect(
					blips(
						[entity({ mapCategory, behavior, noDraw: true })],
						view(),
						null,
					),
				).toHaveLength(0);
			}
		});
	}
	it("refreshes a stationary door when direct-use eligibility changes", () => {
		const before = blips([entity({ mapCategory: "door" })], view(), null)[0];
		const after = blips(
			[entity({ mapCategory: "door-no-direct-use" })],
			view(),
			null,
		)[0];
		expect(after?.guid).toBe(before?.guid);
		expect(after?.clipX).toBe(before?.clipX);
		expect(after?.appearance.category).toBe("door-no-direct-use");
	});
});

describe("world-sized door spans", () => {
	it("projects sideways width and pivot offset through entity and map rotations", () => {
		const door = entity({ mapCategory: "door" });
		const model = { ...door, sidewaysSpan: { minX: 2, maxX: 6, z: 3 } };
		const m = model.placement.localTransform;
		// Rotate local +X onto world +Z; the orthogonal axis rotates onto -X.
		m.m11 = 0;
		m.m13 = 1;
		m.m31 = -1;
		m.m33 = 0;
		const diameter = MAP_MINIMUM_VIEW_DIAMETER * 2;
		const parameters = { ...view(), viewDiameter: diameter };
		const span = blips([model], parameters, null)[0]?.span;
		expect(span?.startX).toBeCloseTo(-6 / diameter);
		expect(span?.endX).toBeCloseTo(-6 / diameter);
		expect(span?.startY).toBeCloseTo(-4 / diameter);
		expect(span?.endY).toBeCloseTo(-12 / diameter);
		const zoomed = blips(
			[model],
			{ ...parameters, viewDiameter: diameter * 2 },
			null,
		)[0]?.span;
		expect(zoomed?.endY).toBeCloseTo(-6 / diameter);
		const turned = blips(
			[model],
			{
				...parameters,
				anchor: { ...parameters.anchor, headingRadians: Math.PI / 2 },
			},
			null,
		)[0]?.span;
		expect(Math.abs((turned?.endX ?? 0) - (turned?.startX ?? 0))).toBeCloseTo(
			8 / diameter,
		);
		expect(turned?.endY).toBeCloseTo(turned?.startY ?? NaN);
	});
	it("retains a crossing span with an off-map origin, but culls a span outside the circle", () => {
		const diameter = MAP_MINIMUM_VIEW_DIAMETER * 2;
		const door = entity({ mapCategory: "door", localX: diameter * 0.6 });
		const parameters = { ...view(), viewDiameter: diameter };
		expect(
			blips(
				[
					{
						...door,
						sidewaysSpan: { minX: -diameter / 4, maxX: diameter / 4, z: 0 },
					},
				],
				parameters,
				null,
			),
		).toHaveLength(1);
		expect(
			blips(
				[{ ...door, sidewaysSpan: { minX: 0, maxX: 5, z: 0 } }],
				parameters,
				null,
			),
		).toHaveLength(0);
	});
	it("preserves a selectable point when geometry is unavailable or has zero sideways width", () => {
		for (const sidewaysSpan of [null, { minX: 0, maxX: 0, z: 0 }]) {
			const selected = blips(
				[{ ...entity({ mapCategory: "door" }), sidewaysSpan }],
				view(),
				null,
			);
			expect(selected).toHaveLength(1);
			expect(selected[0]?.span).toBeNull();
		}
	});
});
