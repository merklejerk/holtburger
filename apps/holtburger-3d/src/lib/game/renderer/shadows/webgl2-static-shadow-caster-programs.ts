import {
	linkWebGL2Program,
	requireWebGL2Uniform,
} from "../../webgl/shader-program";
import { OBJECT_MATERIAL_SELECTOR_ATTRIBUTE } from "../geometry";
import { OBJECT_TEXTURE_UNITS } from "../webgl2/webgl2-object-program";

const SHARED_ALPHA_SAMPLING_GLSL = `
vec2 sourceUv() {
	return uWrapRepeat != 0
		? fract(vTextureCoordinate)
		: clamp(vTextureCoordinate, 0.0, 1.0);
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

float paletteAlpha(int index) {
	if (uPalettedClipMap != 0 && index < 8) return 0.0;
	ivec2 paletteSize = max(ivec2(uPaletteRect.zw), ivec2(1));
	if (index >= paletteSize.x * paletteSize.y) return 0.0;
	ivec2 paletteCoordinate = ivec2(index % paletteSize.x, index / paletteSize.x);
	return texelFetch(uPalette, ivec2(uPaletteRect.xy) + paletteCoordinate, 0).a;
}

float indexedAlphaAt(ivec2 coordinate, ivec2 sourceSize) {
	return paletteAlpha(
		paletteIndexAt(resolveIndexedCoordinate(coordinate, sourceSize))
	);
}

float sampleIndexedPaletteAlphaLinear(vec2 uv) {
	ivec2 sourceSize = ivec2(uBaseRect.zw);
	vec2 texelPosition = uv * vec2(sourceSize) - vec2(0.5);
	ivec2 baseCoordinate = ivec2(floor(texelPosition));
	vec2 blend = fract(texelPosition);
	float top = mix(
		indexedAlphaAt(baseCoordinate, sourceSize),
		indexedAlphaAt(baseCoordinate + ivec2(1, 0), sourceSize),
		blend.x
	);
	float bottom = mix(
		indexedAlphaAt(baseCoordinate + ivec2(0, 1), sourceSize),
		indexedAlphaAt(baseCoordinate + ivec2(1, 1), sourceSize),
		blend.x
	);
	return mix(top, bottom, blend.y);
}

float sampleMaterialAlpha() {
	if (uMaterialKind == 0) return uMaterialColor.a;
	vec2 uv = sourceUv();
	if (uMaterialKind == 1) {
		float directAlpha = (
			uWrapRepeat != 0
				? sampleRepeatingPixelRect(uBase, vTextureCoordinate, uBaseRect).a
				: texture(
					uBase,
					pixelRectUv(uv, uBaseRect, vec2(textureSize(uBase, 0)))
				).a
		) * uMaterialColor.a;
		return directAlpha;
	}
	return sampleIndexedPaletteAlphaLinear(uv) * uMaterialColor.a;
}
`;

/** Texture-free depth-only caster program for baked opaque outdoor static geometry. */
export interface WebGL2StaticOpaqueShadowCasterProgram {
	readonly program: WebGLProgram;
	readonly uniforms: {
		readonly landblockOffset: WebGLUniformLocation;
		readonly lightClip: WebGLUniformLocation;
	};
}

/** Table-backed alpha-test caster program for baked clip-map and blended static ranges. */
export interface WebGL2StaticTableAlphaShadowCasterProgram {
	readonly program: WebGLProgram;
	readonly uniforms: {
		readonly base: WebGLUniformLocation;
		readonly foliageAlphaCutoff: WebGLUniformLocation;
		readonly landblockOffset: WebGLUniformLocation;
		readonly lightClip: WebGLUniformLocation;
		readonly materials: WebGLUniformLocation;
		readonly palette: WebGLUniformLocation;
	};
}

/** Instanced alpha-test caster program for Ring 0 frame-streamed generated foliage. */
export interface WebGL2StaticInstancedAlphaShadowCasterProgram {
	readonly program: WebGLProgram;
	readonly uniforms: {
		readonly base: WebGLUniformLocation;
		readonly baseRect: WebGLUniformLocation;
		readonly foliageAlphaCutoff: WebGLUniformLocation;
		readonly landblockOffset: WebGLUniformLocation;
		readonly lightClip: WebGLUniformLocation;
		readonly materialColor: WebGLUniformLocation;
		readonly materialKind: WebGLUniformLocation;
		readonly palette: WebGLUniformLocation;
		readonly paletteRect: WebGLUniformLocation;
		readonly palettedClipMap: WebGLUniformLocation;
		readonly wrapRepeat: WebGLUniformLocation;
	};
}

/** Compile the zero-texture opaque static caster program. */
export function createWebGL2StaticOpaqueShadowCasterProgram(
	gl: WebGL2RenderingContext,
): WebGL2StaticOpaqueShadowCasterProgram {
	const program = linkWebGL2Program(
		gl,
		"static-shadow-caster-opaque",
		`#version 300 es
precision highp float;
layout(location = 0) in vec3 aPosition;

uniform mat4 uLightClip;
uniform vec3 uLandblockOffset;

void main() {
	gl_Position = uLightClip * vec4(aPosition + uLandblockOffset, 1.0);
}
`,
		`#version 300 es
precision highp float;
void main() {}
`,
	);
	try {
		return {
			program,
			uniforms: {
				landblockOffset: requireWebGL2Uniform(gl, program, "uLandblockOffset"),
				lightClip: requireWebGL2Uniform(gl, program, "uLightClip"),
			},
		};
	} catch (cause) {
		gl.deleteProgram(program);
		throw cause;
	}
}

/** Compile the table-backed alpha-test static caster program. */
export function createWebGL2StaticTableAlphaShadowCasterProgram(
	gl: WebGL2RenderingContext,
): WebGL2StaticTableAlphaShadowCasterProgram {
	const program = linkWebGL2Program(
		gl,
		"static-shadow-caster-table-alpha",
		`#version 300 es
precision highp float;
precision highp int;
layout(location = 0) in vec3 aPosition;
layout(location = 2) in vec2 aTextureCoordinate;
layout(location = ${OBJECT_MATERIAL_SELECTOR_ATTRIBUTE}) in uint aMaterial;

uniform mat4 uLightClip;
uniform vec3 uLandblockOffset;

out vec2 vTextureCoordinate;
flat out highp int vMaterial;

void main() {
	vTextureCoordinate = aTextureCoordinate;
	vMaterial = int(aMaterial);
	gl_Position = uLightClip * vec4(aPosition + uLandblockOffset, 1.0);
}
`,
		`#version 300 es
precision highp float;
precision highp int;
precision highp sampler2D;

uniform sampler2D uBase;
uniform sampler2D uPalette;
uniform highp sampler2D uMaterials;
uniform float uFoliageAlphaCutoff;

in vec2 vTextureCoordinate;
flat in highp int vMaterial;

#define uMaterialColor (texelFetch(uMaterials, ivec2(0, vMaterial), 0))
#define uBaseRect (texelFetch(uMaterials, ivec2(1, vMaterial), 0))
#define uPaletteRect (texelFetch(uMaterials, ivec2(2, vMaterial), 0))
#define uMaterialKind (int(texelFetch(uMaterials, ivec2(3, vMaterial), 0).x))
#define uWrapRepeat (int(texelFetch(uMaterials, ivec2(3, vMaterial), 0).y))
#define uPalettedClipMap (int(texelFetch(uMaterials, ivec2(3, vMaterial), 0).z))
#define uAlphaTest (texelFetch(uMaterials, ivec2(4, vMaterial), 0).x)

${SHARED_ALPHA_SAMPLING_GLSL}

void main() {
	float cutoff = max(uAlphaTest, uFoliageAlphaCutoff);
	if (sampleMaterialAlpha() < cutoff) discard;
}
`,
	);
	try {
		const uniforms = {
			base: requireWebGL2Uniform(gl, program, "uBase"),
			foliageAlphaCutoff: requireWebGL2Uniform(
				gl,
				program,
				"uFoliageAlphaCutoff",
			),
			landblockOffset: requireWebGL2Uniform(gl, program, "uLandblockOffset"),
			lightClip: requireWebGL2Uniform(gl, program, "uLightClip"),
			materials: requireWebGL2Uniform(gl, program, "uMaterials"),
			palette: requireWebGL2Uniform(gl, program, "uPalette"),
		};
		gl.useProgram(program);
		gl.uniform1i(uniforms.base, OBJECT_TEXTURE_UNITS.base);
		gl.uniform1i(uniforms.palette, OBJECT_TEXTURE_UNITS.palette);
		gl.uniform1i(uniforms.materials, OBJECT_TEXTURE_UNITS.materials);
		return { program, uniforms };
	} catch (cause) {
		gl.deleteProgram(program);
		throw cause;
	}
}

/** Compile the instanced alpha-test static caster program for Ring 0 foliage templates. */
export function createWebGL2StaticInstancedAlphaShadowCasterProgram(
	gl: WebGL2RenderingContext,
): WebGL2StaticInstancedAlphaShadowCasterProgram {
	const program = linkWebGL2Program(
		gl,
		"static-shadow-caster-instanced-alpha",
		`#version 300 es
precision highp float;
layout(location = 0) in vec3 aPosition;
layout(location = 2) in vec2 aTextureCoordinate;
layout(location = 3) in mat4 aSourceToLandblock;
layout(location = 7) in vec4 aInstanceColor;

uniform mat4 uLightClip;
uniform vec3 uLandblockOffset;

out vec2 vTextureCoordinate;
out float vInstanceAlpha;

void main() {
	vec3 landblockPosition = (aSourceToLandblock * vec4(aPosition, 1.0)).xyz;
	vTextureCoordinate = aTextureCoordinate;
	vInstanceAlpha = aInstanceColor.a;
	gl_Position = uLightClip * vec4(landblockPosition + uLandblockOffset, 1.0);
}
`,
		`#version 300 es
precision highp float;
precision highp int;
precision highp sampler2D;

uniform sampler2D uBase;
uniform sampler2D uPalette;
uniform int uMaterialKind;
uniform int uWrapRepeat;
uniform int uPalettedClipMap;
uniform vec4 uBaseRect;
uniform vec4 uPaletteRect;
uniform vec4 uMaterialColor;
uniform float uFoliageAlphaCutoff;

in vec2 vTextureCoordinate;
in float vInstanceAlpha;

${SHARED_ALPHA_SAMPLING_GLSL}

void main() {
	if (sampleMaterialAlpha() * vInstanceAlpha < uFoliageAlphaCutoff) discard;
}
`,
	);
	try {
		const uniforms = {
			base: requireWebGL2Uniform(gl, program, "uBase"),
			baseRect: requireWebGL2Uniform(gl, program, "uBaseRect"),
			foliageAlphaCutoff: requireWebGL2Uniform(
				gl,
				program,
				"uFoliageAlphaCutoff",
			),
			landblockOffset: requireWebGL2Uniform(gl, program, "uLandblockOffset"),
			lightClip: requireWebGL2Uniform(gl, program, "uLightClip"),
			materialColor: requireWebGL2Uniform(gl, program, "uMaterialColor"),
			materialKind: requireWebGL2Uniform(gl, program, "uMaterialKind"),
			palette: requireWebGL2Uniform(gl, program, "uPalette"),
			paletteRect: requireWebGL2Uniform(gl, program, "uPaletteRect"),
			palettedClipMap: requireWebGL2Uniform(gl, program, "uPalettedClipMap"),
			wrapRepeat: requireWebGL2Uniform(gl, program, "uWrapRepeat"),
		};
		gl.useProgram(program);
		gl.uniform1i(uniforms.base, OBJECT_TEXTURE_UNITS.base);
		gl.uniform1i(uniforms.palette, OBJECT_TEXTURE_UNITS.palette);
		return { program, uniforms };
	} catch (cause) {
		gl.deleteProgram(program);
		throw cause;
	}
}
