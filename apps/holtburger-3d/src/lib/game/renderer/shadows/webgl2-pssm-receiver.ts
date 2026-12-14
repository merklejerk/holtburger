import { writeMat4ToFloat32Array } from "../../math/matrices";
import { requireWebGL2Uniform } from "../../webgl/shader-program";
import { MAX_OUTDOOR_PSSM_CASCADES } from "./shadow-policy";
import type { ActiveOutdoorPssmFrame } from "./webgl2-outdoor-pssm-pass";

/** Reserved beyond terrain's seven live units and object's three material units. */
export const OUTDOOR_PSSM_TEXTURE_UNIT = 7;

/** Bounded fragment-stage directional entity-shadow lookup shared by eligible receiver variants. */
export const WEBGL2_OUTDOOR_PSSM_GLSL = `
uniform highp sampler2DArray uOutdoorPssmDepth;
uniform mat4 uOutdoorPssmLightClip[${MAX_OUTDOOR_PSSM_CASCADES}];
uniform float uOutdoorPssmSplitFar[${MAX_OUTDOOR_PSSM_CASCADES}];
uniform float uOutdoorPssmTransitionStart[${MAX_OUTDOOR_PSSM_CASCADES}];
uniform float uOutdoorPssmLightDepthSpan[${MAX_OUTDOOR_PSSM_CASCADES}];
uniform int uOutdoorPssmCascadeCount;
uniform float uOutdoorPssmTexelSize;
uniform float uOutdoorPssmReceiverDepthBias;
uniform float uOutdoorPssmNormalOffsetBias;
uniform float uOutdoorPssmFilterRadiusTexels;
uniform vec3 uOutdoorPssmCasterFade;
uniform float uOutdoorPssmOuterFadeStart;
uniform float uOutdoorPssmStrength;

float sampleOutdoorPssmCascade(int cascade, vec3 receiverPosition, vec3 receiverNormal) {
	vec3 offsetPosition = receiverPosition
		+ shadowFilterSafeNormal(receiverNormal) * uOutdoorPssmNormalOffsetBias;
	vec4 lightClip = uOutdoorPssmLightClip[cascade] * vec4(offsetPosition, 1.0);
	vec3 coordinate = lightClip.xyz / lightClip.w * 0.5 + 0.5;
	return evaluateSoftRawDepthShadowLayer(
		uOutdoorPssmDepth,
		cascade,
		coordinate,
		uOutdoorPssmTexelSize,
		uOutdoorPssmReceiverDepthBias,
		uOutdoorPssmFilterRadiusTexels,
		uOutdoorPssmLightDepthSpan[cascade],
		uOutdoorPssmCasterFade
	);
}

float evaluateOutdoorPssmVisibility(
	float cameraForwardDepth,
	vec3 receiverPosition,
	vec3 receiverNormal
) {
	if (uOutdoorPssmCascadeCount <= 0 || uOutdoorPssmStrength <= 0.0) return 1.0;
	float maxDepth = uOutdoorPssmSplitFar[uOutdoorPssmCascadeCount - 1];
	if (cameraForwardDepth < 0.0 || cameraForwardDepth >= maxDepth) return 1.0;
	int cascade = 0;
	for (int index = 0; index < ${MAX_OUTDOOR_PSSM_CASCADES - 1}; index += 1) {
		if (index + 1 < uOutdoorPssmCascadeCount && cameraForwardDepth > uOutdoorPssmSplitFar[index]) {
			cascade = index + 1;
		}
	}
	float visibility = sampleOutdoorPssmCascade(
		cascade,
		receiverPosition,
		receiverNormal
	);
	if (
		cascade + 1 < uOutdoorPssmCascadeCount
		&& cameraForwardDepth >= uOutdoorPssmTransitionStart[cascade]
	) {
		float transition = clamp(
			(cameraForwardDepth - uOutdoorPssmTransitionStart[cascade])
				/ max(
					uOutdoorPssmSplitFar[cascade] - uOutdoorPssmTransitionStart[cascade],
					0.000001
				),
			0.0,
			1.0
		);
		visibility = mix(
			visibility,
			sampleOutdoorPssmCascade(cascade + 1, receiverPosition, receiverNormal),
			transition
		);
	}
	float outerFade = uOutdoorPssmOuterFadeStart < maxDepth
		? 1.0 - smoothstep(uOutdoorPssmOuterFadeStart, maxDepth, cameraForwardDepth)
		: 1.0;
	return mix(1.0, visibility, uOutdoorPssmStrength * outerFade);
}
`;

/** Complete uniform contract compiled into one outdoor receiver program. */
export interface WebGL2OutdoorPssmUniforms {
	readonly cascadeCount: WebGLUniformLocation;
	readonly casterFade: WebGLUniformLocation;
	readonly depth: WebGLUniformLocation;
	readonly filterRadiusTexels: WebGLUniformLocation;
	readonly lightClip: WebGLUniformLocation;
	readonly lightDepthSpan: WebGLUniformLocation;
	readonly normalOffsetBias: WebGLUniformLocation;
	readonly outerFadeStart: WebGLUniformLocation;
	readonly receiverDepthBias: WebGLUniformLocation;
	readonly splitFar: WebGLUniformLocation;
	readonly strength: WebGLUniformLocation;
	readonly texelSize: WebGLUniformLocation;
	readonly transitionStart: WebGLUniformLocation;
}

/** Reusable typed-array staging for one receiver-program activation. */
export interface WebGL2OutdoorPssmUniformScratch {
	readonly lightClip: Float32Array;
	readonly lightDepthSpan: Float32Array;
	readonly splitFar: Float32Array;
	readonly transitionStart: Float32Array;
}

export function createWebGL2OutdoorPssmUniformScratch(): WebGL2OutdoorPssmUniformScratch {
	return {
		lightClip: new Float32Array(MAX_OUTDOOR_PSSM_CASCADES * 16),
		lightDepthSpan: new Float32Array(MAX_OUTDOOR_PSSM_CASCADES),
		splitFar: new Float32Array(MAX_OUTDOOR_PSSM_CASCADES),
		transitionStart: new Float32Array(MAX_OUTDOOR_PSSM_CASCADES),
	};
}

/** Resolve every required location from one linked receiver variant. */
export function requireWebGL2OutdoorPssmUniforms(
	gl: WebGL2RenderingContext,
	program: WebGLProgram,
): WebGL2OutdoorPssmUniforms {
	return {
		cascadeCount: requireWebGL2Uniform(gl, program, "uOutdoorPssmCascadeCount"),
		casterFade: requireWebGL2Uniform(gl, program, "uOutdoorPssmCasterFade"),
		depth: requireWebGL2Uniform(gl, program, "uOutdoorPssmDepth"),
		filterRadiusTexels: requireWebGL2Uniform(
			gl,
			program,
			"uOutdoorPssmFilterRadiusTexels",
		),
		lightClip: requireWebGL2Uniform(gl, program, "uOutdoorPssmLightClip[0]"),
		lightDepthSpan: requireWebGL2Uniform(
			gl,
			program,
			"uOutdoorPssmLightDepthSpan[0]",
		),
		normalOffsetBias: requireWebGL2Uniform(
			gl,
			program,
			"uOutdoorPssmNormalOffsetBias",
		),
		outerFadeStart: requireWebGL2Uniform(
			gl,
			program,
			"uOutdoorPssmOuterFadeStart",
		),
		receiverDepthBias: requireWebGL2Uniform(
			gl,
			program,
			"uOutdoorPssmReceiverDepthBias",
		),
		splitFar: requireWebGL2Uniform(gl, program, "uOutdoorPssmSplitFar[0]"),
		strength: requireWebGL2Uniform(gl, program, "uOutdoorPssmStrength"),
		texelSize: requireWebGL2Uniform(gl, program, "uOutdoorPssmTexelSize"),
		transitionStart: requireWebGL2Uniform(
			gl,
			program,
			"uOutdoorPssmTransitionStart[0]",
		),
	};
}

/** Upload one active view's complete cascade contract, excluding physical texture binding. */
export function bindWebGL2OutdoorPssmUniforms(
	gl: WebGL2RenderingContext,
	uniforms: WebGL2OutdoorPssmUniforms,
	frame: ActiveOutdoorPssmFrame,
	scratch: WebGL2OutdoorPssmUniformScratch,
): void {
	const count = frame.cascades.length;
	for (let index = 0; index < count; index += 1) {
		const cascade = frame.cascades[index]!;
		writeMat4ToFloat32Array(cascade.lightClip, scratch.lightClip, index * 16);
		scratch.lightDepthSpan[index] = cascade.lightDepthSpan;
		scratch.splitFar[index] = cascade.splitFar;
		scratch.transitionStart[index] = cascade.transitionStart;
	}
	const lastSplitFar = frame.cascades[count - 1]?.splitFar ?? 0;
	const outerFadeStart = lastSplitFar * (1 - frame.settings.outerFadeFraction);
	gl.uniform1i(uniforms.depth, OUTDOOR_PSSM_TEXTURE_UNIT);
	gl.uniform1i(uniforms.cascadeCount, count);
	gl.uniformMatrix4fv(
		uniforms.lightClip,
		false,
		scratch.lightClip,
		0,
		count * 16,
	);
	gl.uniform1fv(uniforms.lightDepthSpan, scratch.lightDepthSpan, 0, count);
	gl.uniform1fv(uniforms.splitFar, scratch.splitFar, 0, count);
	gl.uniform1fv(uniforms.transitionStart, scratch.transitionStart, 0, count);
	gl.uniform1f(uniforms.texelSize, 1 / frame.targets.resolution);
	gl.uniform1f(uniforms.receiverDepthBias, frame.settings.receiverDepthBias);
	gl.uniform1f(uniforms.normalOffsetBias, frame.settings.normalOffsetBias);
	gl.uniform1f(uniforms.filterRadiusTexels, frame.settings.filterRadiusTexels);
	gl.uniform3f(
		uniforms.casterFade,
		frame.settings.casterFadeStartMeters,
		frame.settings.casterFadeEndMeters,
		frame.settings.casterFadeFloor,
	);
	gl.uniform1f(uniforms.outerFadeStart, outerFadeStart);
	gl.uniform1f(uniforms.strength, frame.settings.strength);
}

/** Bind neutral uniforms when entity PSSM is inactive in a shared outdoor-shadow receiver. */
export function bindWebGL2InactiveOutdoorPssmUniforms(
	gl: WebGL2RenderingContext,
	uniforms: WebGL2OutdoorPssmUniforms,
): void {
	gl.uniform1i(uniforms.depth, OUTDOOR_PSSM_TEXTURE_UNIT);
	gl.uniform1i(uniforms.cascadeCount, 0);
	gl.uniform1f(uniforms.strength, 0);
}
