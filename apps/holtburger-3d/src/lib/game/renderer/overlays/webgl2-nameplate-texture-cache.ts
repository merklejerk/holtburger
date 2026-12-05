import { paintAlertStar } from "./alert-star-icon";
import type {
	NameplateAppearance,
	NameplateColor,
	NameplateTextAppearance,
	NameplateVisual,
} from "./nameplate-policy";
import type { NameplateContent } from "../../systems/dynamic-presentation-source";
import type {
	NameplateIconRead,
	NameplateIconRepository,
} from "./nameplate-icon-repository";

const NAMEPLATE_STYLE_REVISION = 7;
const MAX_NAMEPLATE_TEXTURE_BYTES = 16 * 1024 * 1024;
const NAMEPLATE_ATLAS_HEIGHT = 2048;
const NAMEPLATE_ATLAS_WIDTH = 2048;
const NAMEPLATE_ATLAS_WIDE_WIDTH = 4096;
const NAMEPLATE_ATLAS_GUTTER = 1;

export interface RasterizedNameplate {
	readonly height: number;
	readonly pixels: TexImageSource;
	readonly width: number;
}

/** Injectable typography boundary; production delegates shaping and rasterization to Canvas2D. */
export interface NameplateRasterizer {
	rasterize(
		visual: NameplateVisual,
		appearance: NameplateAppearance,
		density: number,
	): RasterizedNameplate;
}

export interface NameplateTextureBinding {
	readonly height: number;
	readonly texture: WebGLTexture;
	readonly width: number;
	/** Mutable atlas placement; repacking updates existing draw references in place. */
	readonly atlasUvRect: Float32Array;
}

export interface NameplateTextureCacheDiagnostics {
	/** Physical atlas storage currently resident on the GPU. */
	readonly byteCount: number;
	readonly hitCount: number;
	readonly liveEntryCount: number;
	readonly missCount: number;
	readonly rasterizationCount: number;
	/** Rasters rejected before GPU allocation because their dimensions exceeded a hard bound. */
	readonly rejectedRasterCount: number;
	readonly releaseCount: number;
}

interface CacheEntry {
	readonly binding: NameplateTextureBinding;
	readonly iconIds: NameplateContent["indicators"][number]["iconId"][];
	readonly rasterized: RasterizedNameplate;
	lastDraw: number;
}

interface ActiveNameplateStyle {
	readonly appearance: NameplateAppearance;
	readonly density: number;
	readonly generation: number;
}

interface CachedVisualKey {
	readonly generation: number;
	readonly key: string;
}

/** Renderer-local residency for complete, rarely-changing Canvas nameplate images. */
export class WebGL2NameplateTextureCache {
	readonly #entries = new Map<string, CacheEntry>();
	readonly #gl: WebGL2RenderingContext;
	readonly #rasterizer: NameplateRasterizer;
	readonly #visualKeys = new WeakMap<
		NameplateContent,
		Map<NameplateVisual["category"], CachedVisualKey>
	>();
	#activeStyle: ActiveNameplateStyle | null = null;
	#nextStyleGeneration = 1;
	#hitCount = 0;
	#missCount = 0;
	#rasterizationCount = 0;
	#rejectedRasterCount = 0;
	#releaseCount = 0;
	#destroyed = false;
	#atlas: WebGLTexture | null = null;
	#atlasWidth = NAMEPLATE_ATLAS_WIDTH;
	#shelfX = 0;
	#shelfY = 0;
	#shelfHeight = 0;
	#drawGeneration = 0;

	constructor(gl: WebGL2RenderingContext, rasterizer: NameplateRasterizer) {
		this.#gl = gl;
		this.#rasterizer = rasterizer;
	}

	/** Pin bindings already handed to this draw while a full page is compacted. */
	beginDraw(): void {
		this.#requireAlive();
		this.#drawGeneration += 1;
	}

	/** Reconcile exact installed references only when the owner population revision changes. */
	reconcile(
		visuals: Iterable<NameplateVisual>,
		appearance: NameplateAppearance,
		density: number,
	): void {
		this.#requireAlive();
		this.#activateStyle(appearance, density);
		const referencedKeys = new Set<string>();
		for (const visual of visuals) referencedKeys.add(this.#key(visual));
		for (const [key] of this.#entries) {
			if (referencedKeys.has(key)) continue;
			this.#deleteEntry(key);
		}
		this.#releaseEmptyAtlas();
	}

	/** Resolve one visible value, creating its Canvas and GPU resource only on first use. */
	acquire(visual: NameplateVisual): NameplateTextureBinding {
		this.#requireAlive();
		const style = this.#activeStyle;
		if (style === null)
			throw new Error("Nameplate texture cache has no reconciled style.");
		const key = this.#key(visual);
		const existing = this.#entries.get(key);
		if (existing) {
			this.#hitCount += 1;
			existing.lastDraw = this.#drawGeneration;
			return existing.binding;
		}
		this.#missCount += 1;
		const rasterized = this.#rasterizer.rasterize(
			visual,
			style.appearance,
			style.density,
		);
		this.#rasterizationCount += 1;
		this.#validateDimensions(rasterized);
		const texture = this.#ensureAtlas();
		let placement = this.#place(rasterized);
		if (placement === null) {
			this.#repack();
			placement = this.#place(rasterized);
			if (placement === null)
				throw new Error("Visible nameplate rasters exceed atlas capacity.");
		}
		this.#upload(rasterized, placement.x, placement.y);
		const binding: NameplateTextureBinding = {
			height: rasterized.height,
			texture,
			width: rasterized.width,
			atlasUvRect: this.#uvRect(placement.x, placement.y, rasterized),
		};
		const entry: CacheEntry = {
			binding,
			iconIds: visual.content.indicators.map(({ iconId }) => iconId),
			rasterized,
			lastDraw: this.#drawGeneration,
		};
		this.#entries.set(key, entry);
		return binding;
	}

	/** Delete only complete rasters whose prepared icon pixels may have changed. */
	invalidateIcons(
		ids: Iterable<NameplateContent["indicators"][number]["iconId"]>,
	): void {
		this.#requireAlive();
		const changed = new Set(ids);
		if (changed.size === 0) return;
		for (const [key, entry] of this.#entries)
			if (entry.iconIds.some((id) => changed.has(id))) this.#deleteEntry(key);
		this.#releaseEmptyAtlas();
	}

	diagnostics(): NameplateTextureCacheDiagnostics {
		return {
			byteCount: this.#atlas
				? this.#atlasWidth * NAMEPLATE_ATLAS_HEIGHT * 4
				: 0,
			hitCount: this.#hitCount,
			liveEntryCount: this.#entries.size,
			missCount: this.#missCount,
			rasterizationCount: this.#rasterizationCount,
			rejectedRasterCount: this.#rejectedRasterCount,
			releaseCount: this.#releaseCount,
		};
	}

	destroy(): void {
		if (this.#destroyed) return;
		this.#destroyed = true;
		for (const [key] of this.#entries) this.#deleteEntry(key);
		if (this.#atlas) this.#gl.deleteTexture(this.#atlas);
		this.#atlas = null;
	}

	#validateDimensions(rasterized: RasterizedNameplate): void {
		const maximumDimension = this.#gl.getParameter(
			this.#gl.MAX_TEXTURE_SIZE,
		) as number;
		const bytes = rasterized.width * rasterized.height * 4;
		if (
			!Number.isSafeInteger(rasterized.width) ||
			!Number.isSafeInteger(rasterized.height) ||
			rasterized.width <= 0 ||
			rasterized.height <= 0 ||
			rasterized.width > maximumDimension ||
			rasterized.height > maximumDimension ||
			bytes > MAX_NAMEPLATE_TEXTURE_BYTES
		) {
			this.#rejectedRasterCount += 1;
			throw new Error(
				`Nameplate texture rejected: raster ${rasterized.width}x${rasterized.height} exceeds device or ${MAX_NAMEPLATE_TEXTURE_BYTES}-byte limits.`,
			);
		}
	}

	#activateStyle(appearance: NameplateAppearance, density: number): void {
		if (!Number.isFinite(density) || density <= 0)
			throw new Error("Nameplate raster density must be finite and positive.");
		if (
			this.#activeStyle?.appearance === appearance &&
			this.#activeStyle.density === density
		)
			return;
		this.#activeStyle = {
			appearance,
			density,
			generation: this.#nextStyleGeneration,
		};
		this.#nextStyleGeneration += 1;
		for (const [key] of this.#entries) this.#deleteEntry(key);
		if (this.#atlas) this.#gl.deleteTexture(this.#atlas);
		this.#atlas = null;
		this.#atlasWidth =
			density > 1.25 ? NAMEPLATE_ATLAS_WIDE_WIDTH : NAMEPLATE_ATLAS_WIDTH;
		this.#shelfX = 0;
		this.#shelfY = 0;
		this.#shelfHeight = 0;
	}

	#key(visual: NameplateVisual): string {
		const style = this.#activeStyle;
		if (style === null)
			throw new Error("Nameplate texture cache has no reconciled style.");
		let categoryKeys = this.#visualKeys.get(visual.content);
		if (categoryKeys === undefined) {
			categoryKeys = new Map();
			this.#visualKeys.set(visual.content, categoryKeys);
		}
		const colorCategory =
			visual.content.nameColor === "player" ? "player" : visual.category;
		const cached = categoryKeys.get(colorCategory);
		if (cached?.generation === style.generation) return cached.key;
		// Content objects are replaced, never mutated. Serialize their complete value once per style
		// generation while preserving sharing across distinct equal content objects.
		const key = JSON.stringify([
			NAMEPLATE_STYLE_REVISION,
			style.generation,
			colorCategory,
			visual.content.name,
			visual.content.level,
			visual.content.strikeThrough,
			visual.content.crest === undefined
				? null
				: visual.content.crest.kind === "alert"
					? ["alert"]
					: [
							"label",
							visual.content.crest.text,
							visual.content.crest.color.red,
							visual.content.crest.color.green,
							visual.content.crest.color.blue,
							visual.content.crest.color.alpha,
						],
			visual.content.badge
				? [
						visual.content.badge.text,
						visual.content.badge.color.red,
						visual.content.badge.color.green,
						visual.content.badge.color.blue,
						visual.content.badge.color.alpha,
					]
				: null,
			visual.content.indicators.map(({ kind, iconId }) => [kind, iconId]),
		]);
		categoryKeys.set(colorCategory, { generation: style.generation, key });
		return key;
	}

	#deleteEntry(key: string): void {
		this.#entries.delete(key);
		this.#releaseCount += 1;
	}

	#releaseEmptyAtlas(): void {
		if (this.#entries.size !== 0 || this.#atlas === null) return;
		this.#gl.deleteTexture(this.#atlas);
		this.#atlas = null;
		this.#shelfX = 0;
		this.#shelfY = 0;
		this.#shelfHeight = 0;
	}

	#ensureAtlas(): WebGLTexture {
		if (this.#atlas) return this.#atlas;
		const gl = this.#gl;
		const maximumDimension = gl.getParameter(gl.MAX_TEXTURE_SIZE) as number;
		if (
			this.#atlasWidth > maximumDimension ||
			NAMEPLATE_ATLAS_HEIGHT > maximumDimension
		)
			throw new Error("Nameplate atlas exceeds device texture size.");
		const texture = gl.createTexture();
		if (!texture) throw new Error("Failed to allocate nameplate atlas.");
		try {
			gl.bindTexture(gl.TEXTURE_2D, texture);
			gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
			gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
			gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
			gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
			gl.texImage2D(
				gl.TEXTURE_2D,
				0,
				gl.RGBA,
				this.#atlasWidth,
				NAMEPLATE_ATLAS_HEIGHT,
				0,
				gl.RGBA,
				gl.UNSIGNED_BYTE,
				null,
			);
			gl.bindTexture(gl.TEXTURE_2D, null);
		} catch (cause) {
			gl.bindTexture(gl.TEXTURE_2D, null);
			gl.deleteTexture(texture);
			throw cause;
		}
		this.#atlas = texture;
		return texture;
	}

	#place(rasterized: RasterizedNameplate): { x: number; y: number } | null {
		const width = rasterized.width + 2 * NAMEPLATE_ATLAS_GUTTER;
		const height = rasterized.height + 2 * NAMEPLATE_ATLAS_GUTTER;
		if (width > this.#atlasWidth || height > NAMEPLATE_ATLAS_HEIGHT)
			return null;
		if (this.#shelfX + width > this.#atlasWidth) {
			this.#shelfX = 0;
			this.#shelfY += this.#shelfHeight;
			this.#shelfHeight = 0;
		}
		if (this.#shelfY + height > NAMEPLATE_ATLAS_HEIGHT) return null;
		const x = this.#shelfX + NAMEPLATE_ATLAS_GUTTER;
		const y = this.#shelfY + NAMEPLATE_ATLAS_GUTTER;
		this.#shelfX += width;
		this.#shelfHeight = Math.max(this.#shelfHeight, height);
		return { x, y };
	}

	#uvRect(x: number, y: number, rasterized: RasterizedNameplate): Float32Array {
		return new Float32Array([
			x / this.#atlasWidth,
			y / NAMEPLATE_ATLAS_HEIGHT,
			rasterized.width / this.#atlasWidth,
			rasterized.height / NAMEPLATE_ATLAS_HEIGHT,
		]);
	}

	#upload(rasterized: RasterizedNameplate, x: number, y: number): void {
		const gl = this.#gl;
		gl.bindTexture(gl.TEXTURE_2D, this.#ensureAtlas());
		gl.texSubImage2D(
			gl.TEXTURE_2D,
			0,
			x,
			y,
			gl.RGBA,
			gl.UNSIGNED_BYTE,
			rasterized.pixels,
		);
		gl.bindTexture(gl.TEXTURE_2D, null);
	}

	#repack(): void {
		// Entries already handed to this draw remain live; cold cache entries can be
		// rasterized again on demand after the page is cleared.
		for (const [key, entry] of this.#entries)
			if (entry.lastDraw !== this.#drawGeneration) this.#deleteEntry(key);
		const gl = this.#gl;
		gl.bindTexture(gl.TEXTURE_2D, this.#ensureAtlas());
		gl.texImage2D(
			gl.TEXTURE_2D,
			0,
			gl.RGBA,
			this.#atlasWidth,
			NAMEPLATE_ATLAS_HEIGHT,
			0,
			gl.RGBA,
			gl.UNSIGNED_BYTE,
			null,
		);
		gl.bindTexture(gl.TEXTURE_2D, null);
		this.#shelfX = 0;
		this.#shelfY = 0;
		this.#shelfHeight = 0;
		for (const entry of this.#entries.values()) {
			const placement = this.#place(entry.rasterized);
			if (placement === null)
				throw new Error("Visible nameplate rasters exceed atlas capacity.");
			entry.binding.atlasUvRect.set(
				this.#uvRect(placement.x, placement.y, entry.rasterized),
			);
			this.#upload(entry.rasterized, placement.x, placement.y);
		}
	}

	#requireAlive(): void {
		if (this.#destroyed)
			throw new Error("Nameplate texture cache is destroyed.");
	}
}

/** Browser Canvas implementation kept behind a small testable rasterizer port. */
export class Canvas2DNameplateRasterizer implements NameplateRasterizer {
	readonly #icons: Pick<NameplateIconRepository, "read">;

	constructor(icons: Pick<NameplateIconRepository, "read">) {
		this.#icons = icons;
	}

	rasterize(
		visual: NameplateVisual,
		appearance: NameplateAppearance,
		density: number,
	): RasterizedNameplate {
		if (!Number.isFinite(density) || density <= 0)
			throw new Error("Nameplate raster density must be finite and positive.");
		const canvas = document.createElement("canvas");
		const context = canvas.getContext("2d");
		if (!context)
			throw new Error("Canvas2D is unavailable for nameplate rasterization.");
		const { content } = visual;
		const rows = [
			{
				text: content.name,
				style: appearance.name,
				strikeThrough: content.strikeThrough,
			},
		];
		if (content.level !== null)
			rows.push({
				text: `Level ${content.level}`,
				style: appearance.level,
				strikeThrough: false,
			});
		let textWidth = 0;
		let textHeight = 0;
		for (const row of rows) {
			context.font = canvasFont(row.style, appearance.fontFamily);
			textWidth = Math.max(textWidth, context.measureText(row.text).width);
			textHeight += row.style.fontSizePixels;
		}
		const badgeStyle = appearance.level;
		let badgePillWidth = 0;
		let badgePillHeight = 0;
		let badgeBorderWidth = 0;
		if (content.badge !== undefined) {
			context.font = canvasFont(badgeStyle, appearance.fontFamily);
			const badgeTextWidth = context.measureText(content.badge.text).width;
			const padX = Math.round(badgeStyle.fontSizePixels * 0.45);
			const padY = Math.round(badgeStyle.fontSizePixels * 0.22);
			badgeBorderWidth = Math.max(
				1.5,
				Math.round(badgeStyle.fontSizePixels * 0.08),
			);
			badgePillWidth = badgeTextWidth + padX * 2 + badgeBorderWidth * 2;
			badgePillHeight =
				badgeStyle.fontSizePixels + padY * 2 + badgeBorderWidth * 2;
		}
		const badgeBlockHeight =
			content.badge !== undefined
				? badgePillHeight + appearance.lineGapPixels
				: 0;
		const crest = content.crest;
		const hasAlertCrest = crest?.kind === "alert";
		if (hasAlertCrest && appearance.alertCrestColor === null)
			throw new Error(
				"Alert nameplate crest requires a resolved theme alert color.",
			);
		let crestWidth = 0;
		let crestBlockHeight = 0;
		let crestLabelFont = "";
		let crestLabelFontSize = 0;
		let crestLabelOutlineWidth = 0;
		if (hasAlertCrest) {
			crestWidth = appearance.crestSizePixels;
			crestBlockHeight = appearance.crestSizePixels + appearance.crestGapPixels;
		} else if (crest?.kind === "label") {
			crestLabelFontSize =
				[...crest.text].length <= 2
					? appearance.crestSizePixels
					: Math.round(appearance.crestSizePixels * 0.72);
			crestLabelOutlineWidth = Math.max(
				appearance.name.outlineWidthPixels * 1.5,
				Math.round(crestLabelFontSize * 0.08),
			);
			crestLabelFont = `normal 700 ${crestLabelFontSize}px ${appearance.fontFamily}`;
			context.font = crestLabelFont;
			crestWidth =
				context.measureText(crest.text).width + crestLabelOutlineWidth;
			crestBlockHeight =
				crestLabelFontSize + crestLabelOutlineWidth + appearance.crestGapPixels;
		}
		const iconRowWidth =
			content.indicators.length * appearance.indicatorSizePixels +
			Math.max(0, content.indicators.length - 1) *
				appearance.indicatorGapPixels;
		const cssWidth = Math.ceil(
			Math.max(textWidth, badgePillWidth, iconRowWidth, crestWidth) +
				appearance.horizontalPaddingPixels * 2,
		);
		const rowCount = rows.length + (content.indicators.length > 0 ? 1 : 0);
		const cssHeight = Math.ceil(
			appearance.verticalPaddingPixels * 2 +
				crestBlockHeight +
				badgeBlockHeight +
				textHeight +
				(content.indicators.length > 0 ? appearance.indicatorSizePixels : 0) +
				(rowCount - 1) * appearance.lineGapPixels,
		);
		canvas.width = Math.max(1, Math.ceil(cssWidth * density));
		canvas.height = Math.max(1, Math.ceil(cssHeight * density));
		context.scale(density, density);
		let top = appearance.verticalPaddingPixels;
		if (hasAlertCrest && appearance.alertCrestColor !== null) {
			paintAlertStar(
				context,
				cssWidth / 2,
				top + appearance.crestSizePixels / 2,
				appearance.crestSizePixels,
				canvasColor(appearance.alertCrestColor),
				canvasColor(appearance.outlineColor),
			);
			top += crestBlockHeight;
		}
		context.textAlign = "center";
		context.textBaseline = "middle";
		context.lineJoin = "round";
		if (crest?.kind === "label") {
			const labelCenterY =
				top + (crestLabelFontSize + crestLabelOutlineWidth) / 2;
			context.font = crestLabelFont;
			context.strokeStyle = canvasColor(appearance.outlineColor);
			context.lineWidth = crestLabelOutlineWidth;
			if (crestLabelOutlineWidth > 0)
				context.strokeText(crest.text, cssWidth / 2, labelCenterY);
			context.fillStyle = canvasColor(crest.color);
			context.fillText(crest.text, cssWidth / 2, labelCenterY);
			top += crestBlockHeight;
		}
		if (content.badge !== undefined) {
			const pillCenterY = top + badgePillHeight / 2;
			const innerWidth = badgePillWidth - badgeBorderWidth;
			const innerHeight = badgePillHeight - badgeBorderWidth;
			paintBadgePill(
				context,
				cssWidth / 2,
				pillCenterY,
				innerWidth,
				innerHeight,
				badgeBorderWidth,
				canvasColor(content.badge.color),
			);
			// Blend badge hue toward white so saturated colors stay crisp against the dark pill fill.
			context.fillStyle = canvasColor({
				red: content.badge.color.red + (1 - content.badge.color.red) * 0.55,
				green:
					content.badge.color.green + (1 - content.badge.color.green) * 0.55,
				blue: content.badge.color.blue + (1 - content.badge.color.blue) * 0.55,
				alpha: content.badge.color.alpha,
			});
			context.strokeStyle = canvasColor(appearance.outlineColor);
			context.font = canvasFont(badgeStyle, appearance.fontFamily);
			context.lineWidth = Math.max(1, badgeStyle.outlineWidthPixels * 0.6);
			if (badgeStyle.outlineWidthPixels > 0)
				context.strokeText(content.badge.text, cssWidth / 2, pillCenterY);
			context.fillText(content.badge.text, cssWidth / 2, pillCenterY);
			top += badgeBlockHeight;
		}
		context.strokeStyle = canvasColor(appearance.outlineColor);
		context.fillStyle = canvasColor(
			appearance.fillColors[
				content.nameColor === "player" ? "player" : visual.category
			],
		);
		for (const row of rows) {
			context.font = canvasFont(row.style, appearance.fontFamily);
			context.lineWidth = row.style.outlineWidthPixels;
			const centerY = top + row.style.fontSizePixels / 2;
			if (row.style.outlineWidthPixels > 0)
				context.strokeText(row.text, cssWidth / 2, centerY);
			context.fillText(row.text, cssWidth / 2, centerY);
			if (row.strikeThrough) {
				// Match the text width rather than the wider icon row. Canvas scaling handles density.
				const width = context.measureText(row.text).width;
				const thickness = row.style.fontSizePixels / 16;
				context.fillRect(
					(cssWidth - width) / 2,
					centerY - thickness / 2,
					width,
					thickness,
				);
			}
			top += row.style.fontSizePixels + appearance.lineGapPixels;
		}
		if (content.indicators.length > 0) {
			let left = (cssWidth - iconRowWidth) / 2;
			for (const { iconId } of content.indicators) {
				this.#drawIcon(
					context,
					this.#icons.read(iconId),
					left,
					top,
					appearance.indicatorSizePixels,
				);
				left += appearance.indicatorSizePixels + appearance.indicatorGapPixels;
			}
		}
		return { height: canvas.height, pixels: canvas, width: canvas.width };
	}

	#drawIcon(
		context: CanvasRenderingContext2D,
		read: NameplateIconRead,
		left: number,
		top: number,
		slotSize: number,
	): void {
		if (read.kind !== "ready") return;
		const scale = Math.min(
			slotSize / read.icon.width,
			slotSize / read.icon.height,
		);
		const width = read.icon.width * scale;
		const height = read.icon.height * scale;
		context.drawImage(
			read.icon.image,
			left + (slotSize - width) / 2,
			top + (slotSize - height) / 2,
			width,
			height,
		);
	}
}

function canvasFont(
	appearance: NameplateTextAppearance,
	fontFamily: string,
): string {
	return `${appearance.fontStyle} ${appearance.fontWeight} ${appearance.fontSizePixels}px ${fontFamily}`;
}

function paintBadgePill(
	context: CanvasRenderingContext2D,
	centerX: number,
	centerY: number,
	width: number,
	height: number,
	borderWidth: number,
	borderColor: string,
): void {
	const left = centerX - width / 2;
	const top = centerY - height / 2;
	const right = left + width;
	const bottom = top + height;
	const radius = Math.min(height / 2, width / 2);

	context.beginPath();
	context.moveTo(left + radius, top);
	context.lineTo(right - radius, top);
	context.arcTo(right, top, right, top + radius, radius);
	context.lineTo(right, bottom - radius);
	context.arcTo(right, bottom, right - radius, bottom, radius);
	context.lineTo(left + radius, bottom);
	context.arcTo(left, bottom, left, bottom - radius, radius);
	context.lineTo(left, top + radius);
	context.arcTo(left, top, left + radius, top, radius);
	context.closePath();

	context.fillStyle = "rgba(14, 16, 20, 0.84)";
	context.fill();
	context.strokeStyle = borderColor;
	context.lineWidth = borderWidth;
	context.stroke();
}

function canvasColor(color: NameplateColor): string {
	return `rgba(${color.red * 255}, ${color.green * 255}, ${color.blue * 255}, ${color.alpha})`;
}
