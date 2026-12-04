import {
	compileWebGL2Shader,
	requireWebGL2Uniform,
} from "../../webgl/shader-program";

/** Sampler units bound once for the sky program's lifetime. */
export const SKY_TEXTURE_UNITS = {
	base: 0,
	palette: 1,
} as const;

/**
 * How the fragment stage should read the bound base texture.
 *
 * Mirrors the object program's material kinds, minus the ones the sky cannot reach: sky surfaces
 * are always texture-backed (never solid color) and never carry a detail texture.
 */
export const SKY_MATERIAL_KIND = {
	/** Direct color: `r8g8b8` or `a8r8g8b8`, sampled normally. */
	direct: 0,
	/** `index8`: one byte per texel indexing the bound palette. */
	index8: 1,
	/** `index16`: two bytes per texel indexing the bound palette. */
	index16: 2,
} as const;

/**
 * How the horizon fade attenuates a sky surface's contribution to match its hardware blend state.
 *
 * Every celestial sky draw blends over the cleared framebuffer (`clearColor` = fog or background
 * color), so attenuating each surface's contribution to zero at `elevation <= 0` dissolves both
 * the authored `y = 0` horizon cutoff and the unfogged lower sky hemisphere into the frame's
 * fog/clear color without double-blending or additive halo artifacts.
 */
export const SKY_HORIZON_FADE_MODE = {
	/** No horizon attenuation (after-landscape weather, or when horizon fade is disabled). */
	none: 0,
	/** Standard alpha / opaque `(SRC_ALPHA, ONE_MINUS_SRC_ALPHA)`: scale output alpha. */
	alpha: 1,
	/** Inverse alpha `(ONE_MINUS_SRC_ALPHA, SRC_ALPHA)`: drive output alpha toward 1. */
	inverseAlpha: 2,
	/** Additive `(*, ONE)`: scale output RGB toward 0. */
	additive: 3,
} as const;

/**
 * Sky vertex stage.
 *
 * Celestial objects are orientation-only: retail leaves them at the viewer cell's origin
 * (retail sky time evaluation, writes an identity-origin frame) and makes them distant purely
 * through the pass's extended far plane. The view matrix therefore arrives with its
 * translation already removed, so the sky rotates with the camera but never translates with
 * it.
 */
export function createSkyVertexShader(portalAtlas: boolean): string {
	const portalDeclaration = portalAtlas ? "uniform vec4 uClipTransform;" : "";
	const portalTransform = portalAtlas
		? `clipPosition.xy = clipPosition.xy * uClipTransform.xy
		+ clipPosition.ww * uClipTransform.zw;`
		: "";
	return `#version 300 es
layout(location = 0) in vec3 aPosition;
layout(location = 1) in vec3 aNormal;
layout(location = 2) in vec2 aTextureCoordinate;

uniform mat4 uProjection;
uniform mat4 uView;
uniform mat4 uModel;
/** Authored \`tex_velocity\` phase for this draw, already wrapped into [0, 1). */
uniform vec2 uTextureOffset;
/** Downward angular horizon dip in radians; zero disables the warp. */
uniform float uHorizonDipRadians;
${portalDeclaration}

out vec2 vTextureCoordinate;
/** Camera-relative render-frame direction (Y-up), used to evaluate horizon elevation. */
out vec3 vSkyDirection;

void main() {
	// The normal attribute is bound by the shared object geometry layout but unused: retail draws
	// the sky with lighting suppressed, so there is nothing to light against.
	vTextureCoordinate = aTextureCoordinate + uTextureOffset;
	vec3 worldPosition = (uModel * vec4(aPosition, 1.0)).xyz;
	if (uHorizonDipRadians > 0.0) {
		float radius = length(worldPosition);
		if (radius > 0.0) {
			const float HALF_PI = 1.57079632679;
			float theta = asin(clamp(worldPosition.y / radius, -1.0, 1.0));
			float dippedTheta = theta >= 0.0
				? HALF_PI - (HALF_PI - theta) * ((HALF_PI + uHorizonDipRadians) / HALF_PI)
				: max(theta - uHorizonDipRadians, -HALF_PI);
			float horizLength = length(worldPosition.xz);
			float dippedHoriz = radius * cos(dippedTheta);
			vec2 dippedXz = horizLength > 0.0
				? worldPosition.xz * (dippedHoriz / horizLength)
				: vec2(0.0);
			worldPosition = vec3(dippedXz.x, radius * sin(dippedTheta), dippedXz.y);
		}
	}
	vSkyDirection = worldPosition;
	vec4 clipPosition = uProjection * uView * vec4(worldPosition, 1.0);
	${portalTransform}
	gl_Position = clipPosition;
}
`;
}

/**
 * Sky fragment stage.
 *
 * Deliberately smaller than the object program's: no fog, no scene lighting, no detail
 * texture, and no atlas rect addressing. The sky owns standalone textures, so repeat wrapping
 * is the sampler's job rather than something emulated with \`fract\` and explicit gradients.
 *
 * SEAM: environment override needs fog here. Retail sky drawing forces fog off for the sky
 * pass *except* while an environment override is active — the one case this program cannot
 * express. Re-adding it is not a uniform flip: it means fog uniforms plus the shared
 * `WEBGL2_DISTANCE_FOG_GLSL` chunk, and deciding how fog distance behaves against this pass's
 * extended far plane (`SKY_FAR_PLANE`), which is the interaction most likely to be got wrong.
 * Omitted rather than stubbed because nothing can currently activate an override, and an
 * unreachable fog path would go untested until the day it matters.
 */
export function createSkyFragmentShader(): string {
	return `#version 300 es
precision highp float;
precision highp int;
precision highp sampler2D;

uniform sampler2D uBase;
uniform sampler2D uPalette;
uniform int uMaterialKind;
uniform float uAlphaTest;
/** Retail's indexed clip-map rule: palette indices below 8 are fully transparent. */
uniform int uPalettedClipMap;
/** The surface's own diffuse scale, modulating the sampled texture. Not authored \`max_bright\`. */
uniform float uDiffuse;
/** Authored brightness, replacing the surface's own; 1 where the day group authors none. */
uniform float uLuminosity;
/** Authored \`transparent\`, applied as alpha \`1 - t\`. */
uniform float uAlpha;
/** Blend-aware horizon fade mode from \`SKY_HORIZON_FADE_MODE\`. */
uniform int uHorizonFadeMode;
/** \`vec2(sin(bottom), sin(top))\` elevation ramp over which sky layers reach full strength. */
uniform vec2 uHorizonFadeBounds;

in vec2 vTextureCoordinate;
in vec3 vSkyDirection;
out vec4 fragmentColor;

int paletteIndex() {
	ivec2 size = textureSize(uBase, 0);
	// Indexed surfaces must not filter their index bytes, so address texels directly.
	ivec2 texel = ivec2(floor(fract(vTextureCoordinate) * vec2(size)));
	vec4 encoded = texelFetch(uBase, clamp(texel, ivec2(0), size - ivec2(1)), 0) * 255.0;
	ivec2 bytes = ivec2(floor(encoded.rg + vec2(0.5)));
	return uMaterialKind == ${SKY_MATERIAL_KIND.index8} ? bytes.r : bytes.r + bytes.g * 256;
}

vec4 paletteColor(int index) {
	if (uPalettedClipMap != 0 && index < 8) return vec4(0.0);
	ivec2 size = textureSize(uPalette, 0);
	if (index >= size.x * size.y) return vec4(0.0);
	// Keep discrete palette addresses exact across GPU implementations.
	return texelFetch(
		uPalette,
		ivec2(index % size.x, index / size.x),
		0
	);
}

void main() {
	vec4 color = uMaterialKind == ${SKY_MATERIAL_KIND.direct}
		? texture(uBase, vTextureCoordinate)
		: paletteColor(paletteIndex());
	if (color.a < uAlphaTest) discard;
	// Retail picks one brightness channel, never both. D3DPolyRender branches on the surface's
	// own luminosity: above zero it drives Emissive from it and the diffuse term contributes
	// nothing visible; at zero it takes the else branch and drives Ambient and Diffuse
	// instead. Multiplying the two together was wrong in both directions — it dimmed every
	// emissive layer by its diffuse scale, and it made a zero-luminosity layer resolve to
	// black, which is what the old full-brightness default existed to hide.
	//
	// Both uniforms already carry the day group's authored replacement where one exists and
	// the surface's own value where it does not, which is retail's -1 sentinel behaviour.
	float brightness = uLuminosity > 0.0 ? uLuminosity : uDiffuse;
	vec3 finalRgb = color.rgb * brightness;
	float finalAlpha = color.a * uAlpha;
	if (uHorizonFadeMode != ${SKY_HORIZON_FADE_MODE.none} && uHorizonFadeBounds.y > uHorizonFadeBounds.x) {
		float dirLength = length(vSkyDirection);
		float elevation = dirLength > 0.0 ? vSkyDirection.y / dirLength : 1.0;
		float fade = smoothstep(uHorizonFadeBounds.x, uHorizonFadeBounds.y, elevation);
		if (uHorizonFadeMode == ${SKY_HORIZON_FADE_MODE.additive}) {
			finalRgb *= fade;
		} else if (uHorizonFadeMode == ${SKY_HORIZON_FADE_MODE.inverseAlpha}) {
			finalAlpha = mix(1.0, finalAlpha, fade);
		} else {
			finalAlpha *= fade;
		}
	}
	fragmentColor = vec4(finalRgb, finalAlpha);
}
`;
}

export interface WebGL2SkyProgram {
	readonly program: WebGLProgram;
	/** Present only while drawing sky geometry into the packed outdoor tile. */
	readonly clipTransformUniform: WebGLUniformLocation | null;
	readonly uniforms: {
		readonly projection: WebGLUniformLocation;
		readonly view: WebGLUniformLocation;
		readonly model: WebGLUniformLocation;
		readonly textureOffset: WebGLUniformLocation;
		readonly materialKind: WebGLUniformLocation;
		readonly alphaTest: WebGLUniformLocation;
		readonly palettedClipMap: WebGLUniformLocation;
		readonly diffuse: WebGLUniformLocation;
		readonly luminosity: WebGLUniformLocation;
		readonly alpha: WebGLUniformLocation;
		readonly horizonDipRadians: WebGLUniformLocation;
		readonly horizonFadeMode: WebGLUniformLocation;
		readonly horizonFadeBounds: WebGLUniformLocation;
	};
}

/** Link the sky program and bind its sampler units once. */
export function createWebGL2SkyProgram(
	gl: WebGL2RenderingContext,
	options: {
		readonly portalAtlas?: boolean;
	} = {},
): WebGL2SkyProgram {
	const vertexShader = compileWebGL2Shader(
		gl,
		gl.VERTEX_SHADER,
		createSkyVertexShader(options.portalAtlas ?? false),
	);
	const fragmentShader = compileWebGL2Shader(
		gl,
		gl.FRAGMENT_SHADER,
		createSkyFragmentShader(),
	);
	const program = gl.createProgram();
	if (!program) throw new Error("Failed to allocate sky shader program.");
	gl.attachShader(program, vertexShader);
	gl.attachShader(program, fragmentShader);
	gl.linkProgram(program);
	gl.deleteShader(vertexShader);
	gl.deleteShader(fragmentShader);
	if (!gl.getProgramParameter(program, gl.LINK_STATUS)) {
		const log = gl.getProgramInfoLog(program) ?? "unknown error";
		gl.deleteProgram(program);
		throw new Error(`Failed to link sky shader program: ${log}`);
	}
	gl.useProgram(program);
	gl.uniform1i(
		requireWebGL2Uniform(gl, program, "uBase"),
		SKY_TEXTURE_UNITS.base,
	);
	gl.uniform1i(
		requireWebGL2Uniform(gl, program, "uPalette"),
		SKY_TEXTURE_UNITS.palette,
	);
	gl.useProgram(null);
	return {
		clipTransformUniform: options.portalAtlas
			? requireWebGL2Uniform(gl, program, "uClipTransform")
			: null,
		program,
		uniforms: {
			alpha: requireWebGL2Uniform(gl, program, "uAlpha"),
			alphaTest: requireWebGL2Uniform(gl, program, "uAlphaTest"),
			diffuse: requireWebGL2Uniform(gl, program, "uDiffuse"),
			horizonDipRadians: requireWebGL2Uniform(
				gl,
				program,
				"uHorizonDipRadians",
			),
			horizonFadeBounds: requireWebGL2Uniform(
				gl,
				program,
				"uHorizonFadeBounds",
			),
			horizonFadeMode: requireWebGL2Uniform(gl, program, "uHorizonFadeMode"),
			luminosity: requireWebGL2Uniform(gl, program, "uLuminosity"),
			materialKind: requireWebGL2Uniform(gl, program, "uMaterialKind"),
			model: requireWebGL2Uniform(gl, program, "uModel"),
			palettedClipMap: requireWebGL2Uniform(gl, program, "uPalettedClipMap"),
			projection: requireWebGL2Uniform(gl, program, "uProjection"),
			textureOffset: requireWebGL2Uniform(gl, program, "uTextureOffset"),
			view: requireWebGL2Uniform(gl, program, "uView"),
		},
	};
}
