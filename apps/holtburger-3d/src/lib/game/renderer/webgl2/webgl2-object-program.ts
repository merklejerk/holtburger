import { normalizedRgbColor } from "../../../frontend-color";
import { SHARED_FRONTEND_TUNING } from "../../../frontend-tuning";
import { DYNAMIC_POSE_GLSL } from "./dynamic-pose-shader";
import { OBJECT_MATERIAL_SELECTOR_ATTRIBUTE } from "../geometry";
import {
	linkWebGL2Program,
	requireWebGL2Uniform,
} from "../../webgl/shader-program";
import { WEBGL2_DISTANCE_FOG_GLSL } from "../passes/webgl2-fog";
import { WEBGL2_SCENE_LIGHTING_GLSL } from "../passes/webgl2-lighting";
import {
	bindWebGL2PortalDeferredVisibilityProgram,
	PORTAL_DEFERRED_VISIBILITY_GLSL,
	type WebGL2PortalDeferredVisibilityUniforms,
} from "../portal/portal-deferred-visibility-glsl";
import {
	requireWebGL2OutdoorPssmUniforms,
	WEBGL2_OUTDOOR_PSSM_GLSL,
	type WebGL2OutdoorPssmUniforms,
} from "../shadows/webgl2-pssm-receiver";
import {
	requireWebGL2OutdoorStaticShadowUniforms,
	WEBGL2_OUTDOOR_STATIC_SHADOW_GLSL,
	type WebGL2OutdoorStaticShadowUniforms,
} from "../shadows/webgl2-static-shadow-receiver";
import { WEBGL2_SHADOW_FILTER_GLSL } from "../shadows/webgl2-shadow-filter";
import {
	requireWebGL2EntityGroundingUniforms,
	WEBGL2_ENTITY_GROUNDING_GLSL,
	type WebGL2EntityGroundingUniforms,
} from "../overlays/webgl2-entity-grounding";
import { TRANSPARENT_CANVAS_EMISSION_GLSL } from "../transparent-canvas-emission";

const WINTER_SHADER_TUNING = SHARED_FRONTEND_TUNING.rendering.winter.shader;
function glslHexRgb(color: typeof WINTER_SHADER_TUNING.snowRimColor): string {
	const { red, green, blue } = normalizedRgbColor(color);
	return `vec3(${red.toFixed(4)}, ${green.toFixed(4)}, ${blue.toFixed(4)})`;
}
const WINTER_SNOW_RIM_GLSL = glslHexRgb(WINTER_SHADER_TUNING.snowRimColor);
const WINTER_SNOW_CORE_GLSL = glslHexRgb(WINTER_SHADER_TUNING.snowCoreColor);
const WINTER_FOLIAGE_CHILL_GLSL = `vec3(${WINTER_SHADER_TUNING.foliageChillTint
	.map((v) => v.toFixed(4))
	.join(", ")})`;
const [WINTER_FOLIAGE_FREQ_LO, WINTER_FOLIAGE_FREQ_HI] =
	WINTER_SHADER_TUNING.foliageNoiseFrequencies.map((v) => v.toFixed(2)) as [
		string,
		string,
	];
const [WINTER_ROCK_FREQ_LO, WINTER_ROCK_FREQ_HI] =
	WINTER_SHADER_TUNING.rockNoiseFrequencies.map((v) => v.toFixed(2)) as [
		string,
		string,
	];

/**
 * Where a vertex shader reads its object transform, selected at shader compilation rather than
 * through nullable uniforms.
 *
 * Named for the GLSL storage the transform arrives in, not for how its geometry was produced.
 * The earlier "baked"/"instanced" spelling described geometry and was read that way, which is a
 * different question: a `uniform` draw does read merged geometry, but that is a fact about
 * `prepareBakedStaticObjectGeometry`, not about this field.
 */
export type ObjectVertexTransformSource =
	"uniform" | "attribute" | "pose-table";

/** Material addressing is independent of how vertices obtain their transforms. */
type ObjectMaterialSource = "uniform" | "table";

/** Optional analytic receiver mode compiled only for authored EnvCell shell geometry. */
export type ObjectGroundingMode = "none" | "env-cell-shell";

/**
 * Vertex attribute carrying burned-in interior static light.
 *
 * Locations 0-2 are geometry and 3-7 are the instanced transform and color, so this follows
 * them. Geometry without authored static lighting simply leaves the attribute disabled, and
 * WebGL2's default generic value contributes nothing.
 */
export const OBJECT_BAKED_LIGHT_ATTRIBUTE = 8;

/** Fixed sampler units shared by every linked object-program variant. */
export const OBJECT_TEXTURE_UNITS = {
	base: 0,
	palette: 1,
	detail: 2,
	/** Per-entity part transforms, colors, and UV offsets, independent from shared materials. */
	poses: 3,
	/** Cold appearance records selected by the merged geometry material attribute. */
	materials: 4,
} as const;

/** Build one object vertex variant with explicit fog and transform contracts. */
export function createObjectVertexShader(
	distanceFog: boolean,
	transformSource: ObjectVertexTransformSource = "uniform",
	outdoorPssm = false,
	groundingMode: ObjectGroundingMode = "none",
	materialSource: ObjectMaterialSource = "uniform",
	outdoorStaticShadows = false,
): string {
	const fogDeclarations = distanceFog
		? `
uniform vec3 uCameraPosition;
out float vViewerDistance;`
		: "";
	const fogCalculation = distanceFog
		? "vViewerDistance = length(anchoredPosition - uCameraPosition);"
		: "";
	const transformDeclarations =
		transformSource === "pose-table"
			? `
layout(location = 3) in uint aPart;
${DYNAMIC_POSE_GLSL}`
			: transformSource === "attribute"
				? `
layout(location = 3) in mat4 aSourceToLandblock;
layout(location = 7) in vec4 aInstanceColor;`
				: "uniform mat4 uLocalToLandblock;";
	const transform =
		transformSource === "pose-table"
			? "sourceToLandblock"
			: transformSource === "attribute"
				? "aSourceToLandblock"
				: "uLocalToLandblock";
	const instanceColor =
		transformSource === "pose-table"
			? "texelFetch(uPoses, ivec2(4, uFirstPoseRow + int(aPart)), 0)"
			: transformSource === "attribute"
				? "aInstanceColor"
				: "vec4(1.0)";
	const receivesOutdoorShadow = outdoorPssm || outdoorStaticShadows;
	const pssmDeclarations = receivesOutdoorShadow
		? `
${outdoorPssm ? "out float vOutdoorPssmViewDepth;\n" : ""}out vec3 vOutdoorPssmPosition;
out vec3 vOutdoorPssmNormal;
out vec3 vLightingWithoutSun;`
		: "";
	const groundingDeclarations =
		groundingMode === "env-cell-shell"
			? `
out vec3 vGroundingPosition;
out float vGroundingUpFacing;`
			: "";
	const groundingCalculation =
		groundingMode === "env-cell-shell"
			? `vGroundingPosition = anchoredPosition;
	vGroundingUpFacing = dot(
		safeNormal(mat3(${transform}) * aNormal),
		vec3(0.0, 1.0, 0.0)
	);`
			: "";
	const lightingCalculation = receivesOutdoorShadow
		? `vec3 worldNormal = mat3(${transform}) * aNormal;
	vec3 unitNormal = safeNormal(worldNormal);
	vWorldUp = unitNormal.y;
	vec3 lightingWithoutSun = evaluateAmbient()
		+ aBakedLight
		+ evaluateRuntimeLights(anchoredPosition, unitNormal);
	vLightingWithoutSun = min(lightingWithoutSun, vec3(1.0));
	vLighting = min(lightingWithoutSun + evaluateSun(worldNormal), vec3(1.0));
	${outdoorPssm ? "vec4 viewPosition = uView * vec4(anchoredPosition, 1.0);\n\tvOutdoorPssmViewDepth = -viewPosition.z;" : ""}
	vOutdoorPssmPosition = anchoredPosition;
	vOutdoorPssmNormal = worldNormal;`
		: `vec3 worldNormal = mat3(${transform}) * aNormal;
	vWorldUp = safeNormal(worldNormal).y;
	vLighting = evaluateSceneLighting(
		anchoredPosition,
		worldNormal,
		aBakedLight
	);`;
	const clipCalculation = outdoorPssm
		? "vec4 clipPosition = uProjection * viewPosition;"
		: "vec4 clipPosition = uProjection * uView * vec4(anchoredPosition, 1.0);";
	return `#version 300 es
layout(location = 0) in vec3 aPosition;
layout(location = 1) in vec3 aNormal;
layout(location = 2) in vec2 aTextureCoordinate;
layout(location = ${OBJECT_BAKED_LIGHT_ATTRIBUTE}) in vec3 aBakedLight;

uniform mat4 uProjection;
uniform mat4 uView;
uniform vec3 uLandblockOffset;
// Maps ordinary camera clip coordinates into the active scope-atlas tile. Flat rendering uses
// (1, 1, 0, 0); the viewport supplies the tile's hard raster boundary in portal mode.
uniform vec4 uClipTransform;
${transformDeclarations}
${materialSource === "table" ? `layout(location = ${OBJECT_MATERIAL_SELECTOR_ATTRIBUTE}) in uint aMaterial;\nflat out highp int vMaterial;` : ""}
${fogDeclarations}

${WEBGL2_SCENE_LIGHTING_GLSL}

out vec2 vTextureCoordinate;
flat out vec2 vTextureOffset;
out vec4 vInstanceColor;
out vec3 vLighting;
out float vWorldUp;
${pssmDeclarations}
${groundingDeclarations}

void main() {
	${transformSource === "pose-table" ? "mat4 sourceToLandblock = dynamicSourceToLandblock(aPart);" : ""}
	${materialSource === "table" ? "vMaterial = int(aMaterial);" : ""}
	vec3 landblockPosition = (${transform} * vec4(aPosition, 1.0)).xyz;
	vec3 anchoredPosition = landblockPosition + uLandblockOffset;
	vTextureCoordinate = aTextureCoordinate;
	vTextureOffset = ${transformSource === "pose-table" ? "texelFetch(uPoses, ivec2(5, uFirstPoseRow + int(aPart)), 0).xy" : "vec2(0.0)"};
	vInstanceColor = ${instanceColor};
	// Retail's fixed-function pipeline lights meshes per vertex; the emissive term is added
	// in the fragment stage where the per-draw surface luminosity lives.
	${lightingCalculation}
	${groundingCalculation}
	${fogCalculation}
	${clipCalculation}
	clipPosition.xy = clipPosition.xy * uClipTransform.xy
		+ clipPosition.ww * uClipTransform.zw;
	gl_Position = ${transformSource === "pose-table" ? "vInstanceColor.a == 0.0 ? vec4(2.0, 2.0, 2.0, 1.0) : clipPosition" : "clipPosition"};
}
`;
}

/** Build the object fragment variant; the unfogged variant omits fog uniforms entirely. */
export function createObjectFragmentShader(
	distanceFog: boolean,
	outdoorPssm = false,
	groundingMode: ObjectGroundingMode = "none",
	outdoorStaticShadows = false,
): string {
	return createObjectFragmentShaderVariant(
		distanceFog,
		false,
		outdoorPssm,
		groundingMode,
		false,
		outdoorStaticShadows,
	);
}

/** Build the deferred object variant that rejects fragments outside one authored scope envelope. */
export function createPortalObjectFragmentShader(
	distanceFog: boolean,
	outdoorPssm = false,
	groundingMode: ObjectGroundingMode = "none",
	outdoorStaticShadows = false,
): string {
	return createObjectFragmentShaderVariant(
		distanceFog,
		true,
		outdoorPssm,
		groundingMode,
		false,
		outdoorStaticShadows,
	);
}

function createObjectFragmentShaderVariant(
	distanceFog: boolean,
	portalVisibility: boolean,
	outdoorPssm: boolean,
	groundingMode: ObjectGroundingMode,
	materialTable = false,
	outdoorStaticShadows = false,
): string {
	const fogDeclarations = distanceFog
		? `
uniform int uFogEnabled;
uniform float uFogNear;
uniform float uFogFar;
uniform vec3 uFogColor;

${WEBGL2_DISTANCE_FOG_GLSL}`
		: "";
	const fogApplication = distanceFog
		? "color.rgb = applyDistanceFog(color.rgb, vViewerDistance);"
		: "";
	const portalDeclarations = portalVisibility
		? PORTAL_DEFERRED_VISIBILITY_GLSL
		: "";
	const portalApplication = portalVisibility
		? "if (!portalDeferredFragmentVisible()) discard;"
		: "";
	const receivesOutdoorShadow = outdoorPssm || outdoorStaticShadows;
	const pssmDeclarations = receivesOutdoorShadow
		? `${WEBGL2_SHADOW_FILTER_GLSL}
${outdoorPssm ? WEBGL2_OUTDOOR_PSSM_GLSL : ""}
${outdoorStaticShadows ? WEBGL2_OUTDOOR_STATIC_SHADOW_GLSL : ""}
${outdoorPssm ? "in float vOutdoorPssmViewDepth;\n" : ""}in vec3 vOutdoorPssmPosition;
in vec3 vOutdoorPssmNormal;
in vec3 vLightingWithoutSun;`
		: "";
	const pssmVisibilityExpr = `evaluateOutdoorPssmVisibility(
			vOutdoorPssmViewDepth,
			vOutdoorPssmPosition,
			vOutdoorPssmNormal
		)`;
	const staticVisibilityExpr = `evaluateOutdoorStaticShadowVisibility(
			vOutdoorPssmPosition,
			vOutdoorPssmNormal
		)`;
	const combinedShadowVisibility =
		outdoorPssm && outdoorStaticShadows
			? `min(${pssmVisibilityExpr}, ${staticVisibilityExpr})`
			: outdoorPssm
				? pssmVisibilityExpr
				: staticVisibilityExpr;
	const lighting = receivesOutdoorShadow
		? `mix(
		vLightingWithoutSun,
		vLighting,
		${combinedShadowVisibility}
	)`
		: "vLighting";
	const groundingDeclarations =
		groundingMode === "env-cell-shell"
			? `${WEBGL2_ENTITY_GROUNDING_GLSL}
in vec3 vGroundingPosition;
in float vGroundingUpFacing;`
			: "";
	const groundingApplication =
		groundingMode === "env-cell-shell"
			? "color.rgb *= 1.0 - evaluateEntityGrounding(vGroundingPosition, vGroundingUpFacing);"
			: "";
	return `#version 300 es
precision highp float;
precision highp int;
precision highp sampler2D;

${portalDeclarations}
${pssmDeclarations}
${groundingDeclarations}

uniform sampler2D uBase;
uniform sampler2D uPalette;
uniform sampler2D uDetail;
${
	materialTable
		? `
uniform highp sampler2D uMaterials;
flat in highp int vMaterial;
#define uMaterialColor (texelFetch(uMaterials, ivec2(0, vMaterial), 0))
#define uBaseRect (texelFetch(uMaterials, ivec2(1, vMaterial), 0))
#define uPaletteRect (texelFetch(uMaterials, ivec2(2, vMaterial), 0))
#define uMaterialKind (int(texelFetch(uMaterials, ivec2(3, vMaterial), 0).x))
#define uWrapRepeat (int(texelFetch(uMaterials, ivec2(3, vMaterial), 0).y))
#define uPalettedClipMap (int(texelFetch(uMaterials, ivec2(3, vMaterial), 0).z))
#define uLuminosity (texelFetch(uMaterials, ivec2(3, vMaterial), 0).w)
#define uAlphaTest (texelFetch(uMaterials, ivec2(4, vMaterial), 0).x)
#define uWinterFrost (texelFetch(uMaterials, ivec2(4, vMaterial), 0).y)
#define uWinterFrostDesaturation (texelFetch(uMaterials, ivec2(4, vMaterial), 0).z)
`
		: `
uniform float uAlphaTest;
uniform float uWinterFrost;
uniform float uWinterFrostDesaturation;
uniform int uMaterialKind;
uniform int uWrapRepeat;
uniform int uPalettedClipMap;
// Packed object rects use pixel-space x, y, width, height for exact texel addressing.
uniform vec4 uBaseRect;
uniform vec4 uPaletteRect;
uniform vec4 uMaterialColor;
uniform float uLuminosity;
`
}
uniform int uUseDetail;
uniform vec4 uDetailRect;
uniform float uDetailTiling;
uniform int uCanvasEmissionMode;
${fogDeclarations}

in vec2 vTextureCoordinate;
flat in vec2 vTextureOffset;
in vec4 vInstanceColor;
in vec3 vLighting;
in float vWorldUp;
${distanceFog ? "in float vViewerDistance;" : ""}
out vec4 fragmentColor;

${TRANSPARENT_CANVAS_EMISSION_GLSL}

float winterFrostHash(vec2 cell) {
	vec3 p = fract(vec3(cell.xyx) * vec3(0.1031, 0.1030, 0.0973));
	p += dot(p, p.yzx + 33.33);
	return fract((p.x + p.y) * p.z);
}

float winterFrostNoise(vec2 uv) {
	vec2 i = floor(uv);
	vec2 f = fract(uv);
	vec2 u = f * f * (3.0 - 2.0 * f);
	return mix(
		mix(winterFrostHash(i), winterFrostHash(i + vec2(1.0, 0.0)), u.x),
		mix(winterFrostHash(i + vec2(0.0, 1.0)), winterFrostHash(i + vec2(1.0, 1.0)), u.x),
		u.y
	);
}

vec2 sourceUv() {
	vec2 coordinate = vTextureCoordinate + vTextureOffset;
	return uWrapRepeat != 0 ? fract(coordinate) : clamp(coordinate, 0.0, 1.0);
}

vec2 pixelRectUv(vec2 source, vec4 rect, vec2 atlasSize) {
	return (rect.xy + source * rect.zw) / atlasSize;
}

vec4 sampleRepeatingAtlasRect(
	sampler2D atlasTexture,
	vec2 continuousSource,
	vec2 rectOrigin,
	vec2 rectExtent
) {
	// Preserve the continuous footprint across virtual repeat seams; fract derivatives
	// would otherwise select coarse atlas mips even when the surface is viewed up close.
	vec2 atlasUv = rectOrigin + fract(continuousSource) * rectExtent;
	vec2 atlasGradientX = dFdx(continuousSource) * rectExtent;
	vec2 atlasGradientY = dFdy(continuousSource) * rectExtent;
	return textureGrad(atlasTexture, atlasUv, atlasGradientX, atlasGradientY);
}

vec4 sampleRepeatingPixelRect(
	sampler2D atlasTexture,
	vec2 continuousSource,
	vec4 rect
) {
	vec2 atlasSize = vec2(textureSize(atlasTexture, 0));
	return sampleRepeatingAtlasRect(
		atlasTexture,
		continuousSource,
		rect.xy / atlasSize,
		rect.zw / atlasSize
	);
}

ivec2 resolveIndexedCoordinate(ivec2 coordinate, ivec2 size) {
	if (uWrapRepeat != 0) {
		// Bilinear neighbors lie in [-1, size]: sourceUv already clamps or repeats the UV.
		// Shift into the non-negative range before %, whose negative operands are undefined in ESSL.
		return (coordinate + size) % size;
	}
	return clamp(coordinate, ivec2(0), size - ivec2(1));
}

int paletteIndexAt(ivec2 sourceCoordinate) {
	ivec2 atlasCoordinate = ivec2(uBaseRect.xy) + sourceCoordinate;
	vec4 encoded = texelFetch(uBase, atlasCoordinate, 0) * 255.0;
	ivec2 bytes = ivec2(floor(encoded.rg + vec2(0.5)));
	return uMaterialKind == 2 ? bytes.r : bytes.r + bytes.g * 256;
}

vec4 paletteColor(int index) {
	if (uPalettedClipMap != 0 && index < 8) return vec4(0.0);
	ivec2 paletteSize = max(ivec2(uPaletteRect.zw), ivec2(1));
	if (index >= paletteSize.x * paletteSize.y) return vec4(0.0);
	// Palette entries are discrete addresses: floating mod/division can cross a row boundary.
	ivec2 paletteCoordinate = ivec2(index % paletteSize.x, index / paletteSize.x);
	return texelFetch(uPalette, ivec2(uPaletteRect.xy) + paletteCoordinate, 0);
}

vec4 indexedColorAt(ivec2 coordinate, ivec2 sourceSize) {
	return paletteColor(
		paletteIndexAt(resolveIndexedCoordinate(coordinate, sourceSize))
	);
}

vec4 sampleIndexedPaletteLinear(vec2 uv) {
	ivec2 sourceSize = ivec2(uBaseRect.zw);
	// Match normalized hardware bilinear sampling, whose texel centers lie at n + 0.5.
	vec2 texelPosition = uv * vec2(sourceSize) - vec2(0.5);
	ivec2 baseCoordinate = ivec2(floor(texelPosition));
	vec2 blend = fract(texelPosition);
	vec4 top = mix(
		indexedColorAt(baseCoordinate, sourceSize),
		indexedColorAt(baseCoordinate + ivec2(1, 0), sourceSize),
		blend.x
	);
	vec4 bottom = mix(
		indexedColorAt(baseCoordinate + ivec2(0, 1), sourceSize),
		indexedColorAt(baseCoordinate + ivec2(1, 1), sourceSize),
		blend.x
	);
	return mix(top, bottom, blend.y);
}

vec4 sampleMaterial() {
	if (uMaterialKind == 0) return uMaterialColor;
	vec2 uv = sourceUv();
	if (uMaterialKind == 1) {
		vec4 direct = (
			uWrapRepeat != 0
				? sampleRepeatingPixelRect(uBase, vTextureCoordinate + vTextureOffset, uBaseRect)
				: texture(
					uBase,
					pixelRectUv(uv, uBaseRect, vec2(textureSize(uBase, 0)))
				)
		) * uMaterialColor;
		if (direct.a < uAlphaTest) discard;
		return direct;
	}
	vec4 indexed = sampleIndexedPaletteLinear(uv) * uMaterialColor;
	if (indexed.a < uAlphaTest) discard;
	return indexed;
}

void main() {
	${portalApplication}
	vec4 color = sampleMaterial() * vInstanceColor;
	if (uWinterFrost > 0.0) {
		float luma = dot(color.rgb, vec3(0.299, 0.587, 0.114));
		// Dusted snow clumps locked to authored canopy UVs: positive uWinterFrost (0..1) drives
		// coverage with an ice-blue perimeter shifting to bright white in the snow core, matching
		// the authored snowy pine textures while preserving underlying foliage color.
		float coverage = clamp(uWinterFrost, 0.0, 1.0);
		vec2 frostUv = vTextureCoordinate + vTextureOffset;
		float clumps =
			winterFrostNoise(frostUv * ${WINTER_FOLIAGE_FREQ_LO}) * 0.62 +
			winterFrostNoise(frostUv * ${WINTER_FOLIAGE_FREQ_HI}) * 0.38;
		float snowSignal = luma * 0.85 + clumps * 0.58;
		float threshold = mix(0.72, 0.22, coverage);
		float snowRim = smoothstep(threshold - 0.06, threshold + 0.05, snowSignal);
		float snowCore = smoothstep(threshold + 0.04, threshold + 0.17, snowSignal);
		vec3 snowColor = mix(${WINTER_SNOW_RIM_GLSL}, ${WINTER_SNOW_CORE_GLSL}, snowCore);
		vec3 chilledLeaf = mix(
			color.rgb,
			vec3(luma) * ${WINTER_FOLIAGE_CHILL_GLSL},
			clamp(uWinterFrostDesaturation, 0.0, 1.0)
		);
		color.rgb = mix(chilledLeaf, snowColor, snowRim * 0.94);
	} else if (uWinterFrost < 0.0) {
		// Upward-normal snow caps for solid Generated scenery (rocks, boulders, logs): vertical
		// sides stay bare stone/wood while upward faces receive ice-blue rimmed snow caps.
		float coverage = clamp(-uWinterFrost, 0.0, 1.0);
		vec2 frostUv = vTextureCoordinate + vTextureOffset;
		float breakup =
			winterFrostNoise(frostUv * ${WINTER_ROCK_FREQ_LO}) * 0.65 +
			winterFrostNoise(frostUv * ${WINTER_ROCK_FREQ_HI}) * 0.35;
		float slopeSignal = vWorldUp + (breakup - 0.5) * 0.28;
		float threshold = mix(0.86, 0.32, coverage);
		float snowRim = smoothstep(threshold - 0.08, threshold + 0.04, slopeSignal);
		float snowCore = smoothstep(threshold + 0.03, threshold + 0.18, slopeSignal);
		vec3 snowColor = mix(${WINTER_SNOW_RIM_GLSL}, ${WINTER_SNOW_CORE_GLSL}, snowCore);
		color.rgb = mix(color.rgb, snowColor, snowRim * 0.94);
	}
	// Retail builds one clamped vertex color from emissive plus the lit terms, then the
	// texture stage modulates it (sets Emissive = surface luminosity). Luminosity therefore
	// scales the surface rather than washing it out additively.
	color.rgb *= min(${lighting} + vec3(max(uLuminosity, 0.0)), vec3(1.0));
	if (uUseDetail != 0) {
		vec4 detail = sampleRepeatingAtlasRect(
			uDetail,
			vTextureCoordinate * uDetailTiling,
			uDetailRect.xy,
			uDetailRect.zw - uDetailRect.xy
		);
		float detailAlpha = clamp(detail.a, 0.0, 1.0);
		color.rgb = clamp(
			color.rgb * (detail.rgb + (1.0 - detailAlpha)),
			vec3(0.0),
			vec3(1.0)
		);
	}
	${groundingApplication}
	${fogApplication}
	fragmentColor = encodeTransparentCanvasEmission(color, uCanvasEmissionMode);
}
`;
}

/** View, lighting, and physical sampler bindings shared by every object input representation. */
interface WebGL2ObjectProgramCommon {
	readonly program: WebGLProgram;
	/** Null for ordinary draws; otherwise the sole per-draw authored-scope selector. */
	readonly portalVisibilityUniforms: WebGL2PortalDeferredVisibilityUniforms | null;
	/** Present only on the dedicated outdoor receiver variant. */
	readonly outdoorPssmUniforms: WebGL2OutdoorPssmUniforms | null;
	/** Present on outdoor receivers that sample the cached 2-ring static shadow map. */
	readonly outdoorStaticShadowUniforms: WebGL2OutdoorStaticShadowUniforms | null;
	/** Present only on the dedicated EnvCell-shell grounding variant. */
	readonly entityGroundingUniforms: WebGL2EntityGroundingUniforms | null;
	readonly uniforms: {
		readonly ambientColor: WebGLUniformLocation;
		readonly dynamicLightCount: WebGLUniformLocation;
		readonly dynamicLightPositionRange: WebGLUniformLocation;
		readonly dynamicLightColorIntensity: WebGLUniformLocation;
		readonly staticLightCount: WebGLUniformLocation;
		readonly staticLightPositionRange: WebGLUniformLocation;
		readonly staticLightColorIntensity: WebGLUniformLocation;
		readonly ambientLevel: WebGLUniformLocation;
		readonly base: WebGLUniformLocation;
		readonly canvasEmissionMode: WebGLUniformLocation;
		readonly clipTransform: WebGLUniformLocation;
		readonly detail: WebGLUniformLocation;
		readonly detailRect: WebGLUniformLocation;
		readonly detailTiling: WebGLUniformLocation;
		readonly landblockOffset: WebGLUniformLocation;
		readonly palette: WebGLUniformLocation;
		readonly projection: WebGLUniformLocation;
		readonly sunColor: WebGLUniformLocation;
		readonly sunVector: WebGLUniformLocation;
		readonly useDetail: WebGLUniformLocation;
		readonly view: WebGLUniformLocation;
	};
}

/** Ordinary materials supply these values per draw rather than through a selector table. */
interface WebGL2ObjectProgramBase extends WebGL2ObjectProgramCommon {
	readonly materialSource: "uniform";
	readonly uniforms: WebGL2ObjectProgramCommon["uniforms"] & {
		readonly alphaTest: WebGLUniformLocation;
		readonly baseRect: WebGLUniformLocation;
		readonly luminosity: WebGLUniformLocation;
		readonly materialColor: WebGLUniformLocation;
		readonly materialKind: WebGLUniformLocation;
		readonly paletteRect: WebGLUniformLocation;
		readonly palettedClipMap: WebGLUniformLocation;
		readonly winterFrost: WebGLUniformLocation;
		readonly winterFrostDesaturation: WebGLUniformLocation;
		readonly wrapRepeat: WebGLUniformLocation;
	};
}

/** Material-table bindings shared by static and articulated shading. */
interface WebGL2TableObjectProgramBase extends WebGL2ObjectProgramCommon {
	readonly materialSource: "table";
	readonly uniforms: WebGL2ObjectProgramCommon["uniforms"] & {
		/** Cold material-table sampler, initialized once when the program is linked. */
		readonly materials: WebGLUniformLocation;
	};
}

/** Articulated transforms and material addressing use independent tables. */
export interface WebGL2DynamicObjectProgram extends WebGL2TableObjectProgramBase {
	readonly transformSource: "pose-table";
	readonly uniforms: WebGL2TableObjectProgramBase["uniforms"] & {
		/** Pose page sampler, initialized once when the program is linked. */
		readonly poses: WebGLUniformLocation;
		/** First row of the whole entity in its frame's pose page. */
		readonly firstPoseRow: WebGLUniformLocation;
	};
}

/** Static material selectors require no pose page or per-vertex transform selector. */
export interface WebGL2StaticTableObjectProgram extends WebGL2TableObjectProgramBase {
	readonly transformSource: "uniform";
	readonly uniforms: WebGL2TableObjectProgramBase["uniforms"] & {
		/** Publication-local transform shared by every material range in the draw. */
		readonly localToLandblock: WebGLUniformLocation;
	};
}

/** Static table shading retains the same distance-fog contract as ordinary objects. */
export interface WebGL2FogStaticTableObjectProgram extends WebGL2StaticTableObjectProgram {
	readonly fogUniforms: WebGL2FogObjectProgram["fogUniforms"];
}

/** Fogged merged color shares the ordinary distance-fog binding contract. */
export interface WebGL2FogDynamicObjectProgram extends WebGL2DynamicObjectProgram {
	readonly fogUniforms: WebGL2FogObjectProgram["fogUniforms"];
}

/** Baked object program with one draw-scoped local transform uniform. */
export interface WebGL2ObjectProgram extends WebGL2ObjectProgramBase {
	readonly transformSource: "uniform";
	readonly uniforms: WebGL2ObjectProgramBase["uniforms"] & {
		readonly localToLandblock: WebGLUniformLocation;
	};
}

/** Instanced object program whose transforms and colors are vertex attributes. */
export interface WebGL2InstancedObjectProgram extends WebGL2ObjectProgramBase {
	readonly transformSource: "attribute";
}

/** Opaque-only program carrying the shared distance-fog uniform contract. */
export interface WebGL2FogObjectProgram extends WebGL2ObjectProgram {
	readonly fogUniforms: {
		readonly cameraPosition: WebGLUniformLocation;
		readonly fogColor: WebGLUniformLocation;
		readonly fogEnabled: WebGLUniformLocation;
		readonly fogFar: WebGLUniformLocation;
		readonly fogNear: WebGLUniformLocation;
	};
}

/** Fogged instanced program carrying the same distance-fog uniform contract. */
export interface WebGL2FogInstancedObjectProgram extends WebGL2InstancedObjectProgram {
	readonly fogUniforms: WebGL2FogObjectProgram["fogUniforms"];
}

interface WebGL2ObjectProgramOptions {
	readonly distanceFog: boolean;
	readonly groundingMode: ObjectGroundingMode;
	readonly outdoorPssm: boolean;
	readonly outdoorStaticShadows: boolean;
	readonly portalVisibility: boolean;
}

/** Admitted storage combinations: matrix instance attributes occupy the material selector slot. */
type WebGL2ObjectInputs =
	| {
			readonly materialSource?: "uniform";
			readonly transformSource?: "uniform" | "attribute";
	  }
	| {
			readonly materialSource: "table";
			readonly transformSource: "uniform";
	  }
	| {
			readonly materialSource: "table";
			readonly transformSource: "pose-table";
			readonly portalVisibility?: false;
			readonly outdoorPssm?: false;
	  };

/** Compile the default fogged baked object-material program. */
export function createWebGL2ObjectProgram(
	gl: WebGL2RenderingContext,
): WebGL2FogObjectProgram;
/** Compile a fogged baked program with optional outdoor shadow reception. */
export function createWebGL2ObjectProgram(
	gl: WebGL2RenderingContext,
	options: {
		readonly distanceFog: true;
		readonly groundingMode?: ObjectGroundingMode;
		readonly outdoorPssm?: boolean;
		readonly outdoorStaticShadows?: boolean;
		readonly portalVisibility?: false;
		readonly materialSource?: "uniform";
		readonly transformSource?: "uniform";
	},
): WebGL2FogObjectProgram;
/** Compile an unfogged program for transparent and additive static materials. */
export function createWebGL2ObjectProgram(
	gl: WebGL2RenderingContext,
	options: {
		readonly distanceFog: false;
		readonly groundingMode?: ObjectGroundingMode;
		readonly outdoorPssm?: boolean;
		readonly outdoorStaticShadows?: boolean;
		readonly portalVisibility?: false;
		readonly materialSource?: "uniform";
		readonly transformSource?: "uniform";
	},
): WebGL2ObjectProgram;
/** Compile a fogged object program backed by matrix/color instance attributes. */
export function createWebGL2ObjectProgram(
	gl: WebGL2RenderingContext,
	options: {
		readonly distanceFog: true;
		readonly outdoorPssm?: boolean;
		readonly outdoorStaticShadows?: boolean;
		readonly portalVisibility?: false;
		readonly materialSource?: "uniform";
		readonly transformSource: "attribute";
	},
): WebGL2FogInstancedObjectProgram;
/** Compile an unfogged object program backed by matrix/color instance attributes. */
export function createWebGL2ObjectProgram(
	gl: WebGL2RenderingContext,
	options: {
		readonly distanceFog: false;
		readonly outdoorPssm?: boolean;
		readonly outdoorStaticShadows?: boolean;
		readonly portalVisibility?: false;
		readonly materialSource?: "uniform";
		readonly transformSource: "attribute";
	},
): WebGL2InstancedObjectProgram;
/** Compile an unfogged baked program with scope-envelope visibility. */
export function createWebGL2ObjectProgram(
	gl: WebGL2RenderingContext,
	options: {
		readonly distanceFog: false;
		readonly groundingMode?: ObjectGroundingMode;
		readonly outdoorPssm?: boolean;
		readonly outdoorStaticShadows?: boolean;
		readonly portalVisibility: true;
		readonly materialSource?: "uniform";
		readonly transformSource?: "uniform";
	},
): WebGL2ObjectProgram;
/** Compile an unfogged instanced program with scope-envelope visibility. */
export function createWebGL2ObjectProgram(
	gl: WebGL2RenderingContext,
	options: {
		readonly distanceFog: false;
		readonly outdoorPssm?: boolean;
		readonly outdoorStaticShadows?: boolean;
		readonly portalVisibility: true;
		readonly materialSource?: "uniform";
		readonly transformSource: "attribute";
	},
): WebGL2InstancedObjectProgram;
/** Compile merged dynamic color against composed depth with optional distance fog and static shadows. */
export function createWebGL2ObjectProgram(
	gl: WebGL2RenderingContext,
	options: {
		readonly distanceFog: boolean;
		readonly outdoorPssm: false;
		readonly outdoorStaticShadows?: boolean;
		readonly portalVisibility: false;
		readonly transformSource: "pose-table";
		readonly materialSource: "table";
	},
): WebGL2DynamicObjectProgram | WebGL2FogDynamicObjectProgram;
/** Compile table-backed static shading without an articulated pose contract. */
export function createWebGL2ObjectProgram(
	gl: WebGL2RenderingContext,
	options: {
		readonly distanceFog: boolean;
		readonly outdoorPssm: boolean;
		readonly outdoorStaticShadows?: boolean;
		readonly portalVisibility: boolean;
		readonly transformSource: "uniform";
		readonly materialSource: "table";
	},
): WebGL2StaticTableObjectProgram | WebGL2FogStaticTableObjectProgram;
export function createWebGL2ObjectProgram(
	gl: WebGL2RenderingContext,
	options: Partial<WebGL2ObjectProgramOptions> & WebGL2ObjectInputs = {},
):
	| WebGL2ObjectProgram
	| WebGL2FogObjectProgram
	| WebGL2InstancedObjectProgram
	| WebGL2FogInstancedObjectProgram
	| WebGL2DynamicObjectProgram
	| WebGL2FogDynamicObjectProgram
	| WebGL2StaticTableObjectProgram
	| WebGL2FogStaticTableObjectProgram {
	const distanceFog = options.distanceFog ?? true;
	const portalVisibility = options.portalVisibility ?? false;
	const outdoorPssm = options.outdoorPssm ?? false;
	const outdoorStaticShadows = options.outdoorStaticShadows ?? false;
	const groundingMode = options.groundingMode ?? "none";
	const transformSource = options.transformSource ?? "uniform";
	const materialSource = options.materialSource ?? "uniform";
	if (
		groundingMode === "env-cell-shell" &&
		(outdoorPssm || outdoorStaticShadows || transformSource !== "uniform")
	) {
		throw new Error(
			"EnvCell grounding requires a baked non-shadow-receiving object program.",
		);
	}
	const program = linkWebGL2Program(
		gl,
		`object transform=${transformSource} material=${materialSource} fog=${distanceFog} portal=${portalVisibility} pssm=${outdoorPssm} staticShadows=${outdoorStaticShadows} grounding=${groundingMode}`,
		createObjectVertexShader(
			distanceFog,
			transformSource,
			outdoorPssm,
			groundingMode,
			materialSource,
			outdoorStaticShadows,
		),
		createObjectFragmentShaderVariant(
			distanceFog,
			portalVisibility,
			outdoorPssm,
			groundingMode,
			materialSource === "table",
			outdoorStaticShadows,
		),
	);
	try {
		const uniforms: WebGL2ObjectProgramCommon["uniforms"] = {
			ambientColor: requireWebGL2Uniform(gl, program, "uAmbientColor"),
			dynamicLightCount: requireWebGL2Uniform(
				gl,
				program,
				"uDynamicLightCount",
			),
			dynamicLightPositionRange: requireWebGL2Uniform(
				gl,
				program,
				"uDynamicLightPositionRange[0]",
			),
			dynamicLightColorIntensity: requireWebGL2Uniform(
				gl,
				program,
				"uDynamicLightColorIntensity[0]",
			),
			staticLightCount: requireWebGL2Uniform(gl, program, "uStaticLightCount"),
			staticLightPositionRange: requireWebGL2Uniform(
				gl,
				program,
				"uStaticLightPositionRange[0]",
			),
			staticLightColorIntensity: requireWebGL2Uniform(
				gl,
				program,
				"uStaticLightColorIntensity[0]",
			),
			ambientLevel: requireWebGL2Uniform(gl, program, "uAmbientLevel"),
			base: requireWebGL2Uniform(gl, program, "uBase"),
			canvasEmissionMode: requireWebGL2Uniform(
				gl,
				program,
				"uCanvasEmissionMode",
			),
			clipTransform: requireWebGL2Uniform(gl, program, "uClipTransform"),
			detail: requireWebGL2Uniform(gl, program, "uDetail"),
			detailRect: requireWebGL2Uniform(gl, program, "uDetailRect"),
			detailTiling: requireWebGL2Uniform(gl, program, "uDetailTiling"),
			landblockOffset: requireWebGL2Uniform(gl, program, "uLandblockOffset"),
			palette: requireWebGL2Uniform(gl, program, "uPalette"),
			projection: requireWebGL2Uniform(gl, program, "uProjection"),
			sunColor: requireWebGL2Uniform(gl, program, "uSunColor"),
			sunVector: requireWebGL2Uniform(gl, program, "uSunVector"),
			useDetail: requireWebGL2Uniform(gl, program, "uUseDetail"),
			view: requireWebGL2Uniform(gl, program, "uView"),
		};
		// Sampler-unit assignments are link-lifetime invariants. Program construction owns this
		// one-time mutation; renderer state mirrors begin unknown after all programs are created.
		gl.useProgram(program);
		gl.uniform1i(uniforms.base, OBJECT_TEXTURE_UNITS.base);
		gl.uniform1i(uniforms.palette, OBJECT_TEXTURE_UNITS.palette);
		gl.uniform1i(uniforms.detail, OBJECT_TEXTURE_UNITS.detail);
		const portalVisibilityUniforms = portalVisibility
			? bindWebGL2PortalDeferredVisibilityProgram(gl, program)
			: null;
		const outdoorPssmUniforms = outdoorPssm
			? requireWebGL2OutdoorPssmUniforms(gl, program)
			: null;
		const outdoorStaticShadowUniforms = outdoorStaticShadows
			? requireWebGL2OutdoorStaticShadowUniforms(gl, program)
			: null;
		const entityGroundingUniforms =
			groundingMode === "env-cell-shell"
				? requireWebGL2EntityGroundingUniforms(gl, program)
				: null;
		const common = {
			program,
			entityGroundingUniforms,
			outdoorPssmUniforms,
			outdoorStaticShadowUniforms,
			portalVisibilityUniforms,
		};
		let objectProgram:
			| WebGL2ObjectProgram
			| WebGL2InstancedObjectProgram
			| WebGL2DynamicObjectProgram
			| WebGL2StaticTableObjectProgram;
		if (options.materialSource === "table") {
			const materials = requireWebGL2Uniform(gl, program, "uMaterials");
			gl.uniform1i(materials, OBJECT_TEXTURE_UNITS.materials);
			const tableUniforms = { ...uniforms, materials };
			if (options.transformSource === "pose-table") {
				const poses = requireWebGL2Uniform(gl, program, "uPoses");
				gl.uniform1i(poses, OBJECT_TEXTURE_UNITS.poses);
				objectProgram = {
					...common,
					transformSource: options.transformSource,
					materialSource: options.materialSource,
					uniforms: {
						...tableUniforms,
						poses,
						firstPoseRow: requireWebGL2Uniform(gl, program, "uFirstPoseRow"),
					},
				};
			} else {
				objectProgram = {
					...common,
					transformSource: options.transformSource,
					materialSource: options.materialSource,
					uniforms: {
						...tableUniforms,
						localToLandblock: requireWebGL2Uniform(
							gl,
							program,
							"uLocalToLandblock",
						),
					},
				};
			}
		} else {
			const materialUniforms = {
				...uniforms,
				alphaTest: requireWebGL2Uniform(gl, program, "uAlphaTest"),
				baseRect: requireWebGL2Uniform(gl, program, "uBaseRect"),
				luminosity: requireWebGL2Uniform(gl, program, "uLuminosity"),
				materialColor: requireWebGL2Uniform(gl, program, "uMaterialColor"),
				materialKind: requireWebGL2Uniform(gl, program, "uMaterialKind"),
				paletteRect: requireWebGL2Uniform(gl, program, "uPaletteRect"),
				palettedClipMap: requireWebGL2Uniform(gl, program, "uPalettedClipMap"),
				winterFrost: requireWebGL2Uniform(gl, program, "uWinterFrost"),
				winterFrostDesaturation: requireWebGL2Uniform(
					gl,
					program,
					"uWinterFrostDesaturation",
				),
				wrapRepeat: requireWebGL2Uniform(gl, program, "uWrapRepeat"),
			};
			objectProgram =
				options.transformSource !== "attribute"
					? {
							...common,
							transformSource: "uniform",
							materialSource: "uniform",
							uniforms: {
								...materialUniforms,
								localToLandblock: requireWebGL2Uniform(
									gl,
									program,
									"uLocalToLandblock",
								),
							},
						}
					: {
							...common,
							transformSource: options.transformSource,
							materialSource: "uniform",
							uniforms: materialUniforms,
						};
		}
		if (!distanceFog) return objectProgram;
		return {
			...objectProgram,
			fogUniforms: {
				cameraPosition: requireWebGL2Uniform(gl, program, "uCameraPosition"),
				fogColor: requireWebGL2Uniform(gl, program, "uFogColor"),
				fogEnabled: requireWebGL2Uniform(gl, program, "uFogEnabled"),
				fogFar: requireWebGL2Uniform(gl, program, "uFogFar"),
				fogNear: requireWebGL2Uniform(gl, program, "uFogNear"),
			},
		};
	} catch (error) {
		gl.deleteProgram(program);
		throw error;
	}
}
