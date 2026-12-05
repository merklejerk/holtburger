import { describe, expect, it, vi } from "vitest";

import { SHARED_FRAME_SETTINGS } from "../../../frontend-frame-settings";
import { nameplateIconId } from "../../systems/dynamic-presentation-source";
import type { NameplateVisual } from "./nameplate-policy";
import {
	Canvas2DNameplateRasterizer,
	WebGL2NameplateTextureCache,
	type NameplateRasterizer,
} from "./webgl2-nameplate-texture-cache";

const APPEARANCE = SHARED_FRAME_SETTINGS.nameplates.appearance;
const ICON_ID = nameplateIconId("fixture");
const PLATE: NameplateVisual = {
	category: "mob",
	content: { strikeThrough: false, indicators: [], level: 42, name: "Drudge" },
};

function createFixture(
	options: { readonly width?: number; readonly height?: number } = {},
) {
	const createdTextures: WebGLTexture[] = [];
	const deletedTextures: WebGLTexture[] = [];
	const texImage2D = vi.fn();
	const gl = {
		CLAMP_TO_EDGE: 1,
		LINEAR: 2,
		MAX_TEXTURE_SIZE: 3,
		RGBA: 4,
		TEXTURE_2D: 5,
		TEXTURE_MAG_FILTER: 6,
		TEXTURE_MIN_FILTER: 7,
		TEXTURE_WRAP_S: 8,
		TEXTURE_WRAP_T: 9,
		UNSIGNED_BYTE: 10,
		bindTexture: () => undefined,
		createTexture: () => {
			const texture = {} as WebGLTexture;
			createdTextures.push(texture);
			return texture;
		},
		deleteTexture: (texture: WebGLTexture) => deletedTextures.push(texture),
		getParameter: () => 4_096,
		texImage2D,
		texSubImage2D: vi.fn(),
		texParameteri: () => undefined,
	} as unknown as WebGL2RenderingContext;
	const rasterize = vi.fn(() => ({
		height: options.height ?? 32,
		pixels: {} as TexImageSource,
		width: options.width ?? 128,
	}));
	const rasterizer = { rasterize } satisfies NameplateRasterizer;
	return {
		cache: new WebGL2NameplateTextureCache(gl, rasterizer),
		createdTextures,
		deletedTextures,
		rasterize,
		texImage2D,
	};
}

describe("WebGL2NameplateTextureCache", () => {
	it("keeps a summon palette override distinct from ordinary mob text", () => {
		const fixture = createFixture();
		const summon: NameplateVisual = {
			...PLATE,
			content: { ...PLATE.content, nameColor: "player" },
		};
		fixture.cache.reconcile([PLATE, summon], APPEARANCE, 1);
		expect(fixture.cache.acquire(summon)).not.toBe(
			fixture.cache.acquire(PLATE),
		);
		expect(fixture.rasterize).toHaveBeenCalledTimes(2);
		expect(summon.category).toBe("mob");
	});
	it("keeps alert crest rasters distinct and paints the star above the name row", () => {
		const alertAppearance = {
			...APPEARANCE,
			alertCrestColor: { red: 0.4, green: 0.9, blue: 1, alpha: 0.95 },
		};
		const fixture = createFixture();
		const alerted: NameplateVisual = {
			...PLATE,
			content: { ...PLATE.content, crest: { kind: "alert" } },
		};
		fixture.cache.reconcile([PLATE, alerted], alertAppearance, 1);
		expect(fixture.cache.acquire(alerted)).not.toBe(
			fixture.cache.acquire(PLATE),
		);
		expect(fixture.rasterize).toHaveBeenCalledTimes(2);

		const context = {
			font: "",
			measureText: (text: string) => ({ width: text.length * 10 }),
			save: vi.fn(),
			restore: vi.fn(),
			translate: vi.fn(),
			scale: vi.fn(),
			beginPath: vi.fn(),
			moveTo: vi.fn(),
			lineTo: vi.fn(),
			closePath: vi.fn(),
			stroke: vi.fn(),
			fill: vi.fn(),
			strokeText: vi.fn(),
			fillText: vi.fn(),
			fillRect: vi.fn(),
		};
		vi.stubGlobal("document", {
			createElement: () => ({ getContext: () => context }),
		});
		try {
			const rasterizer = new Canvas2DNameplateRasterizer({
				read: () => {
					throw new Error("No bottom-row icons expected");
				},
			});
			expect(() => rasterizer.rasterize(alerted, APPEARANCE, 1)).toThrow(
				/alert color/i,
			);
			const result = rasterizer.rasterize(alerted, alertAppearance, 1);
			expect(context.fill).toHaveBeenCalledTimes(1);
			expect(context.stroke).toHaveBeenCalledTimes(1);
			expect(context.fillText).toHaveBeenCalledTimes(2);
			const nameCenterY = context.fillText.mock.calls[0]?.[2] as number;
			expect(nameCenterY).toBe(
				alertAppearance.verticalPaddingPixels +
					alertAppearance.crestSizePixels +
					alertAppearance.crestGapPixels +
					alertAppearance.name.fontSizePixels / 2,
			);
			expect(result.height).toBeGreaterThan(
				alertAppearance.crestSizePixels + alertAppearance.name.fontSizePixels,
			);
		} finally {
			vi.unstubAllGlobals();
		}
	});
	it("keeps label crest rasters distinct by text and color and paints floating crest text above the name row", () => {
		const amber = { red: 1, green: 0.77, blue: 0.24, alpha: 0.96 };
		const magenta = { red: 1, green: 0.3, blue: 0.8, alpha: 0.96 };
		const fixture = createFixture();
		const alertVisual: NameplateVisual = {
			...PLATE,
			content: { ...PLATE.content, crest: { kind: "alert" } },
		};
		const markVisual: NameplateVisual = {
			...PLATE,
			content: {
				...PLATE.content,
				crest: { kind: "label", text: "!", color: amber },
			},
		};
		const textVisual: NameplateVisual = {
			...PLATE,
			content: {
				...PLATE.content,
				crest: { kind: "label", text: "Kill 1st", color: amber },
			},
		};
		const recoloredVisual: NameplateVisual = {
			...PLATE,
			content: {
				...PLATE.content,
				crest: { kind: "label", text: "Kill 1st", color: magenta },
			},
		};
		fixture.cache.reconcile(
			[PLATE, alertVisual, markVisual, textVisual, recoloredVisual],
			APPEARANCE,
			1,
		);
		const bindings = new Set([
			fixture.cache.acquire(PLATE),
			fixture.cache.acquire(alertVisual),
			fixture.cache.acquire(markVisual),
			fixture.cache.acquire(textVisual),
			fixture.cache.acquire(recoloredVisual),
		]);
		expect(bindings.size).toBe(5);
		expect(fixture.rasterize).toHaveBeenCalledTimes(5);

		const strokeText = vi.fn();
		const fillText = vi.fn();
		const context = {
			font: "",
			fillStyle: "",
			strokeStyle: "",
			lineWidth: 0,
			lineJoin: "miter",
			textAlign: "start",
			textBaseline: "alphabetic",
			measureText: (text: string) => ({ width: text.length * 14 }),
			scale: vi.fn(),
			strokeText,
			fillText,
			fillRect: vi.fn(),
		};
		vi.stubGlobal("document", {
			createElement: () => ({ getContext: () => context }),
		});
		try {
			const rasterizer = new Canvas2DNameplateRasterizer({
				read: () => {
					throw new Error("No bottom-row icons expected");
				},
			});
			const markResult = rasterizer.rasterize(markVisual, APPEARANCE, 1);
			expect(strokeText).toHaveBeenCalledWith(
				"!",
				expect.any(Number),
				expect.any(Number),
			);
			expect(fillText.mock.calls[0]?.[0]).toBe("!");
			expect(fillText.mock.calls[1]?.[0]).toBe(PLATE.content.name);
			const markCenterY = fillText.mock.calls[0]?.[2] as number;
			const nameCenterY = fillText.mock.calls[1]?.[2] as number;
			expect(markCenterY).toBeLessThan(nameCenterY);

			fillText.mockClear();
			strokeText.mockClear();
			const wideVisual: NameplateVisual = {
				...PLATE,
				content: {
					...PLATE.content,
					crest: {
						kind: "label",
						text: "Focus This Golem First",
						color: amber,
					},
				},
			};
			const wideResult = rasterizer.rasterize(wideVisual, APPEARANCE, 1);
			expect(wideResult.width).toBeGreaterThan(markResult.width);
			expect(fillText.mock.calls[0]?.[0]).toBe("Focus This Golem First");
		} finally {
			vi.unstubAllGlobals();
		}
	});
	it.each([false, true])(
		"paints name-only strikeout when enabled: %s",
		(strikeThrough) => {
			const fillRect = vi.fn();
			const context = {
				font: "",
				measureText: (text: string) => ({ width: text.length * 10 }),
				scale: vi.fn(),
				strokeText: vi.fn(),
				fillText: vi.fn(),
				fillRect,
			};
			vi.stubGlobal("document", {
				createElement: () => ({ getContext: () => context }),
			});
			try {
				new Canvas2DNameplateRasterizer({
					read: () => {
						throw new Error("No icons expected");
					},
				}).rasterize(
					{ ...PLATE, content: { ...PLATE.content, strikeThrough } },
					APPEARANCE,
					2,
				);
				expect(context.fillText).toHaveBeenCalledTimes(2);
				expect(fillRect).toHaveBeenCalledTimes(strikeThrough ? 1 : 0);
				if (strikeThrough)
					expect(fillRect).toHaveBeenCalledWith(
						APPEARANCE.horizontalPaddingPixels +
							((`Level ${PLATE.content.level}`.length -
								PLATE.content.name.length) *
								10) /
								2,
						APPEARANCE.verticalPaddingPixels +
							APPEARANCE.name.fontSizePixels / 2 -
							APPEARANCE.name.fontSizePixels / 32,
						PLATE.content.name.length * 10,
						APPEARANCE.name.fontSizePixels / 16,
					);
			} finally {
				vi.unstubAllGlobals();
			}
		},
	);

	it("distinguishes struck and plain text even with identical icons", () => {
		const fixture = createFixture();
		const struck = {
			...PLATE,
			content: { ...PLATE.content, strikeThrough: true },
		};
		fixture.cache.reconcile([PLATE, struck], APPEARANCE, 1);
		expect(fixture.cache.acquire(struck)).not.toBe(
			fixture.cache.acquire(PLATE),
		);
		expect(fixture.rasterize).toHaveBeenCalledTimes(2);
	});

	it("rasterizes indicators on a dedicated row below name and optional level", () => {
		const fillText = vi.fn();
		const strokeText = vi.fn();
		const drawImage = vi.fn();
		const context = {
			drawImage,
			fillText,
			font: "",
			lineJoin: "miter",
			lineWidth: 0,
			measureText: (text: string) => ({ width: text.length * 10 }),
			scale: vi.fn(),
			strokeText,
			textAlign: "start",
			textBaseline: "alphabetic",
		} as unknown as CanvasRenderingContext2D;
		const canvas = {
			getContext: () => context,
			height: 0,
			width: 0,
		};
		vi.stubGlobal("document", {
			createElement: () => canvas,
		});
		try {
			const raster = new Canvas2DNameplateRasterizer({
				read: () => ({
					kind: "ready",
					icon: {
						height: 8,
						image: {} as CanvasImageSource,
						release: () => undefined,
						width: 16,
					},
				}),
			}).rasterize(
				{
					...PLATE,
					content: {
						strikeThrough: false,
						indicators: [{ kind: "icon", iconId: ICON_ID }],
						level: null,
						name: "Corpse",
					},
				},
				APPEARANCE,
				1,
			);

			expect(raster.height).toBe(
				Math.ceil(
					APPEARANCE.verticalPaddingPixels * 2 +
						APPEARANCE.name.fontSizePixels +
						APPEARANCE.lineGapPixels +
						APPEARANCE.indicatorSizePixels,
				),
			);
			expect(fillText).toHaveBeenCalledOnce();
			expect(fillText).toHaveBeenCalledWith(
				"Corpse",
				expect.any(Number),
				APPEARANCE.verticalPaddingPixels + APPEARANCE.name.fontSizePixels / 2,
			);
			expect(drawImage).toHaveBeenCalledWith(
				expect.anything(),
				expect.any(Number),
				APPEARANCE.verticalPaddingPixels +
					APPEARANCE.name.fontSizePixels +
					APPEARANCE.lineGapPixels +
					(APPEARANCE.indicatorSizePixels -
						APPEARANCE.indicatorSizePixels / 2) /
						2,
				APPEARANCE.indicatorSizePixels,
				APPEARANCE.indicatorSizePixels / 2,
			);
			expect(strokeText).toHaveBeenCalledTimes(
				APPEARANCE.name.outlineWidthPixels > 0 ? 1 : 0,
			);
		} finally {
			vi.unstubAllGlobals();
		}
	});

	it("requires reconciliation to establish the active raster style", () => {
		const fixture = createFixture();
		expect(() => fixture.cache.acquire(PLATE)).toThrow("no reconciled style");
	});

	it("shares one lazily allocated texture for a complete visual value", () => {
		const fixture = createFixture();
		const equalPlate: NameplateVisual = {
			category: PLATE.category,
			content: { ...PLATE.content },
		};
		fixture.cache.reconcile([PLATE, equalPlate], APPEARANCE, 1);

		const first = fixture.cache.acquire(PLATE);
		const second = fixture.cache.acquire(equalPlate);

		expect(second).toBe(first);
		expect(fixture.rasterize).toHaveBeenCalledOnce();
		expect(fixture.rasterize).toHaveBeenCalledWith(PLATE, APPEARANCE, 1);
		expect(fixture.texImage2D).toHaveBeenCalledOnce();
		expect(fixture.cache.diagnostics()).toEqual({
			byteCount: 2048 * 2048 * 4,
			hitCount: 1,
			liveEntryCount: 1,
			missCount: 1,
			rasterizationCount: 1,
			rejectedRasterCount: 0,
			releaseCount: 0,
		});
	});

	it("releases the shared atlas when the last installed raster disappears", () => {
		const fixture = createFixture();
		fixture.cache.reconcile([PLATE, PLATE], APPEARANCE, 1);
		fixture.cache.acquire(PLATE);

		fixture.cache.reconcile([PLATE, PLATE], APPEARANCE, 1);
		expect(fixture.deletedTextures).toEqual([]);

		fixture.cache.reconcile([], APPEARANCE, 1);
		expect(fixture.deletedTextures).toEqual(fixture.createdTextures);
		expect(fixture.cache.diagnostics()).toMatchObject({
			byteCount: 0,
			liveEntryCount: 0,
			releaseCount: 1,
		});
	});

	it("repositions pinned bindings when a full page is compacted", () => {
		const fixture = createFixture({ width: 2000, height: 1000 });
		const second: NameplateVisual = {
			...PLATE,
			content: { ...PLATE.content, name: "Second" },
		};
		const third: NameplateVisual = {
			...PLATE,
			content: { ...PLATE.content, name: "Third" },
		};
		fixture.cache.reconcile([PLATE, second, third], APPEARANCE, 1);
		fixture.cache.beginDraw();
		fixture.cache.acquire(PLATE);
		const pinned = fixture.cache.acquire(second);
		const oldY = pinned.atlasUvRect[1];
		fixture.cache.beginDraw();
		fixture.cache.acquire(second);
		const added = fixture.cache.acquire(third);
		expect(pinned.atlasUvRect[1]).toBeLessThan(oldY);
		expect(added.texture).toBe(pinned.texture);
		expect(fixture.cache.diagnostics().liveEntryCount).toBe(2);
		expect(fixture.createdTextures).toHaveLength(1);
		expect(fixture.deletedTextures).toHaveLength(0);
	});

	it("rerasterizes the active population when raster density changes", () => {
		const fixture = createFixture();

		fixture.cache.reconcile([PLATE], APPEARANCE, 1);
		fixture.cache.acquire(PLATE);
		fixture.cache.reconcile([PLATE], APPEARANCE, 2);
		fixture.cache.acquire(PLATE);

		expect(fixture.rasterize).toHaveBeenCalledTimes(2);
		expect(fixture.cache.diagnostics()).toMatchObject({
			liveEntryCount: 1,
			releaseCount: 1,
		});
	});

	it("keeps category colors and changed appearance in the complete visual key", () => {
		const fixture = createFixture();
		const player = { ...PLATE, category: "player" as const };
		const selfPlayer = { ...PLATE, category: "selfPlayer" as const };
		const italic = {
			...APPEARANCE,
			name: { ...APPEARANCE.name, fontStyle: "italic" as const },
		};

		fixture.cache.reconcile([PLATE, player, selfPlayer], APPEARANCE, 1);
		fixture.cache.acquire(PLATE);
		fixture.cache.acquire(player);
		fixture.cache.acquire(selfPlayer);
		fixture.cache.reconcile([PLATE], italic, 1);
		fixture.cache.acquire(PLATE);

		expect(fixture.rasterize).toHaveBeenCalledTimes(4);
		expect(fixture.cache.diagnostics()).toMatchObject({
			liveEntryCount: 1,
			releaseCount: 3,
		});
	});

	it("keeps ordered indicator rows in the complete visual key", () => {
		const fixture = createFixture();
		const secondId = nameplateIconId("second");
		const opened: NameplateVisual = {
			...PLATE,
			content: {
				...PLATE.content,
				strikeThrough: false,
				indicators: [
					{ kind: "icon", iconId: ICON_ID },
					{ kind: "icon", iconId: secondId },
				],
			},
		};
		const equivalent: NameplateVisual = {
			...opened,
			content: {
				...opened.content,
				strikeThrough: false,
				indicators: [
					{ iconId: ICON_ID, kind: "icon" },
					{ iconId: secondId, kind: "icon" },
				],
			},
		};
		const reordered: NameplateVisual = {
			...opened,
			content: {
				...opened.content,
				strikeThrough: false,
				indicators: [...opened.content.indicators].reverse(),
			},
		};
		fixture.cache.reconcile([opened, equivalent, reordered], APPEARANCE, 1);

		expect(fixture.cache.acquire(equivalent)).toBe(
			fixture.cache.acquire(opened),
		);
		fixture.cache.acquire(reordered);

		expect(fixture.rasterize).toHaveBeenCalledTimes(2);
	});

	it("invalidates only complete textures that depend on a settled icon", () => {
		const fixture = createFixture();
		const opened: NameplateVisual = {
			...PLATE,
			content: {
				...PLATE.content,
				strikeThrough: false,
				indicators: [{ kind: "icon", iconId: ICON_ID }],
			},
		};
		fixture.cache.reconcile([PLATE, opened], APPEARANCE, 1);
		fixture.cache.acquire(PLATE);
		fixture.cache.acquire(opened);

		fixture.cache.invalidateIcons([ICON_ID]);

		expect(fixture.cache.diagnostics()).toMatchObject({
			liveEntryCount: 1,
			releaseCount: 1,
		});
		expect(fixture.deletedTextures).toHaveLength(0);
		fixture.cache.acquire(opened);
		expect(fixture.rasterize).toHaveBeenCalledTimes(3);
	});

	it("records and rejects an oversized raster before allocating a texture", () => {
		const fixture = createFixture({ width: 4_097 });
		fixture.cache.reconcile([PLATE], APPEARANCE, 1);

		expect(() => fixture.cache.acquire(PLATE)).toThrow(
			"Nameplate texture rejected",
		);
		expect(fixture.createdTextures).toEqual([]);
		expect(fixture.cache.diagnostics()).toMatchObject({
			liveEntryCount: 0,
			rejectedRasterCount: 1,
		});
	});

	it("destroys every live texture exactly once and rejects later use", () => {
		const fixture = createFixture();
		const npc = {
			category: "npc" as const,
			content: {
				strikeThrough: false,
				indicators: [],
				level: null,
				name: "Town Crier",
			},
		};
		fixture.cache.reconcile([PLATE, npc], APPEARANCE, 1);
		fixture.cache.acquire(PLATE);
		fixture.cache.acquire(npc);

		fixture.cache.destroy();
		fixture.cache.destroy();

		expect(fixture.deletedTextures).toEqual(fixture.createdTextures);
		expect(() => fixture.cache.acquire(PLATE)).toThrow(
			"Nameplate texture cache is destroyed",
		);
	});

	it("keeps badge rasters distinct by text and color and paints badge above name row", () => {
		const fixture = createFixture();
		const redBadge = {
			...PLATE,
			content: {
				...PLATE.content,
				badge: {
					text: "Kill 1st",
					color: { red: 1, green: 0.2, blue: 0.2, alpha: 0.95 },
				},
			},
		};
		const cyanBadge = {
			...PLATE,
			content: {
				...PLATE.content,
				badge: {
					text: "Kill 1st",
					color: { red: 0.2, green: 0.9, blue: 1, alpha: 0.95 },
				},
			},
		};
		fixture.cache.reconcile([PLATE, redBadge, cyanBadge], APPEARANCE, 1);
		expect(fixture.cache.acquire(redBadge)).not.toBe(
			fixture.cache.acquire(PLATE),
		);
		expect(fixture.cache.acquire(redBadge)).not.toBe(
			fixture.cache.acquire(cyanBadge),
		);
		expect(fixture.rasterize).toHaveBeenCalledTimes(3);

		const fillText = vi.fn();
		const strokeText = vi.fn();
		const fill = vi.fn();
		const stroke = vi.fn();
		const strokeStyles: string[] = [];
		let currentStrokeStyle = "";
		const context = {
			beginPath: vi.fn(),
			moveTo: vi.fn(),
			lineTo: vi.fn(),
			arcTo: vi.fn(),
			closePath: vi.fn(),
			fill,
			stroke: () => {
				strokeStyles.push(currentStrokeStyle);
				stroke();
			},
			fillStyle: "",
			get strokeStyle() {
				return currentStrokeStyle;
			},
			set strokeStyle(value: string) {
				currentStrokeStyle = value;
			},
			fillText,
			font: "",
			lineJoin: "miter",
			lineWidth: 0,
			measureText: (text: string) => ({ width: text.length * 10 }),
			scale: vi.fn(),
			strokeText,
			textAlign: "start",
			textBaseline: "alphabetic",
		} as unknown as CanvasRenderingContext2D;
		vi.stubGlobal("document", {
			createElement: () => ({
				getContext: () => context,
				height: 0,
				width: 0,
			}),
		});
		try {
			const raster = new Canvas2DNameplateRasterizer({
				read: () => ({ kind: "loading" }),
			}).rasterize(redBadge, APPEARANCE, 1);
			const padY = Math.round(APPEARANCE.level.fontSizePixels * 0.22);
			const borderWidth = Math.max(
				1.5,
				Math.round(APPEARANCE.level.fontSizePixels * 0.08),
			);
			const pillHeight =
				APPEARANCE.level.fontSizePixels + padY * 2 + borderWidth * 2;
			expect(raster.height).toBe(
				Math.ceil(
					APPEARANCE.verticalPaddingPixels * 2 +
						pillHeight +
						APPEARANCE.name.fontSizePixels +
						APPEARANCE.level.fontSizePixels +
						APPEARANCE.lineGapPixels * 2,
				),
			);
			expect(fill).toHaveBeenCalledTimes(1);
			expect(stroke).toHaveBeenCalledTimes(1);
			expect(strokeStyles[0]).toBe("rgba(255, 51, 51, 0.95)");
			expect(fillText.mock.calls.map(([text]) => text)).toEqual([
				"Kill 1st",
				PLATE.content.name,
				`Level ${PLATE.content.level}`,
			]);
		} finally {
			vi.unstubAllGlobals();
		}
	});
});
