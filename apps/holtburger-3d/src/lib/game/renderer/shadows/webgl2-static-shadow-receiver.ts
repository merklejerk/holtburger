import { writeMat4ToFloat32Array } from "../../math/matrices";
import { requireWebGL2Uniform } from "../../webgl/shader-program";
import {
	OUTDOOR_STATIC_SHADOW_RING_COUNT,
	type OutdoorStaticShadowSettings,
} from "./shadow-policy";
import type { RebasedStaticShadowRing } from "./outdoor-static-shadows";
import type { WebGL2PssmShadowTargetSet } from "./webgl2-pssm-shadow-targets";

/** Dedicated unit beyond terrain's seven live units and entity PSSM's unit 7. */
export const OUTDOOR_STATIC_SHADOW_TEXTURE_UNIT = 8;

/** Active per-view cached static shadow state consumed by outdoor receivers. */
export interface ActiveOutdoorStaticShadowFrame {
	/** Active camera XZ in anchor-relative coordinates for pop-free radial fade-in. */
	readonly cameraAnchorX: number;
	readonly cameraAnchorZ: number;
	readonly rings: readonly RebasedStaticShadowRing[];
	readonly settings: OutdoorStaticShadowSettings;
	readonly targets: WebGL2PssmShadowTargetSet;
	/** Furthest guaranteed camera distance where static shadows remain visible. */
	readonly maximumDistance: number;
}

/**
 * Soft raw-depth 2-ring static shadow lookup shared by outdoor receivers.
 *
 * Ring selection and outer fade use horizontal distance from the live camera (guaranteed within
 * the cached ring by the hysteresis triangle inequality) so approaching a distant building or tree
 * smoothly fades its shadow in without popping when a cached ring recenters.
 */
export const WEBGL2_OUTDOOR_STATIC_SHADOW_GLSL = `
uniform highp sampler2DArray uStaticShadowDepth;
uniform mat4 uStaticShadowLightClip[${OUTDOOR_STATIC_SHADOW_RING_COUNT}];
// x = lightDepthSpan (m), y = per-ring normal offset bias (m), z = camera usable radius, w = transition or outer fade start
uniform vec4 uStaticShadowRingBounds[${OUTDOOR_STATIC_SHADOW_RING_COUNT}];
uniform vec2 uStaticShadowCameraXZ;
uniform float uStaticShadowTexelSize;
uniform float uStaticShadowReceiverDepthBias;
uniform float uStaticShadowFilterRadiusTexels;
uniform vec3 uStaticShadowCasterFade;
uniform float uStaticShadowStrength;

float sampleStaticShadowRing(int ring, vec3 receiverPosition, vec3 unitNormal) {
	vec4 bounds = uStaticShadowRingBounds[ring];
	vec3 offsetPosition = receiverPosition + unitNormal * bounds.y;
	vec4 lightClip = uStaticShadowLightClip[ring] * vec4(offsetPosition, 1.0);
	vec3 coordinate = lightClip.xyz / lightClip.w * 0.5 + 0.5;
	return evaluateSoftRawDepthShadowLayer(
		uStaticShadowDepth,
		ring,
		coordinate,
		uStaticShadowTexelSize,
		uStaticShadowReceiverDepthBias,
		uStaticShadowFilterRadiusTexels,
		bounds.x,
		uStaticShadowCasterFade
	);
}

float evaluateOutdoorStaticShadowVisibility(
	vec3 receiverPosition,
	vec3 receiverNormal
) {
	if (uStaticShadowStrength <= 0.0) return 1.0;
	vec4 farBounds = uStaticShadowRingBounds[1];
	float cameraDistance = length(receiverPosition.xz - uStaticShadowCameraXZ);
	if (cameraDistance >= farBounds.z) return 1.0;

	vec3 unitNormal = shadowFilterSafeNormal(receiverNormal);
	vec4 nearBounds = uStaticShadowRingBounds[0];
	float visibility;
	if (cameraDistance < nearBounds.z) {
		visibility = sampleStaticShadowRing(0, receiverPosition, unitNormal);
		if (cameraDistance >= nearBounds.w) {
			float blend = clamp(
				(cameraDistance - nearBounds.w) / max(nearBounds.z - nearBounds.w, 0.0001),
				0.0,
				1.0
			);
			visibility = mix(
				visibility,
				sampleStaticShadowRing(1, receiverPosition, unitNormal),
				blend
			);
		}
	} else {
		visibility = sampleStaticShadowRing(1, receiverPosition, unitNormal);
	}
	float outerFade = farBounds.w < farBounds.z
		? 1.0 - smoothstep(farBounds.w, farBounds.z, cameraDistance)
		: 1.0;
	return mix(1.0, visibility, uStaticShadowStrength * outerFade);
}
`;

/** Complete uniform contract compiled into one static-shadow-receiving shader. */
export interface WebGL2OutdoorStaticShadowUniforms {
	readonly cameraXZ: WebGLUniformLocation;
	readonly casterFade: WebGLUniformLocation;
	readonly depth: WebGLUniformLocation;
	readonly filterRadiusTexels: WebGLUniformLocation;
	readonly lightClip: WebGLUniformLocation;
	readonly receiverDepthBias: WebGLUniformLocation;
	readonly ringBounds: WebGLUniformLocation;
	readonly strength: WebGLUniformLocation;
	readonly texelSize: WebGLUniformLocation;
}

/** Reusable typed-array staging for static shadow uniform binding. */
export interface WebGL2OutdoorStaticShadowUniformScratch {
	readonly lightClip: Float32Array;
	readonly ringBounds: Float32Array;
}

export function createWebGL2OutdoorStaticShadowUniformScratch(): WebGL2OutdoorStaticShadowUniformScratch {
	return {
		lightClip: new Float32Array(OUTDOOR_STATIC_SHADOW_RING_COUNT * 16),
		ringBounds: new Float32Array(OUTDOOR_STATIC_SHADOW_RING_COUNT * 4),
	};
}

/** Resolve every static-shadow uniform from one linked receiver program. */
export function requireWebGL2OutdoorStaticShadowUniforms(
	gl: WebGL2RenderingContext,
	program: WebGLProgram,
): WebGL2OutdoorStaticShadowUniforms {
	return {
		cameraXZ: requireWebGL2Uniform(gl, program, "uStaticShadowCameraXZ"),
		casterFade: requireWebGL2Uniform(gl, program, "uStaticShadowCasterFade"),
		depth: requireWebGL2Uniform(gl, program, "uStaticShadowDepth"),
		filterRadiusTexels: requireWebGL2Uniform(
			gl,
			program,
			"uStaticShadowFilterRadiusTexels",
		),
		lightClip: requireWebGL2Uniform(gl, program, "uStaticShadowLightClip[0]"),
		receiverDepthBias: requireWebGL2Uniform(
			gl,
			program,
			"uStaticShadowReceiverDepthBias",
		),
		ringBounds: requireWebGL2Uniform(gl, program, "uStaticShadowRingBounds[0]"),
		strength: requireWebGL2Uniform(gl, program, "uStaticShadowStrength"),
		texelSize: requireWebGL2Uniform(gl, program, "uStaticShadowTexelSize"),
	};
}

/** Upload active rebased 2-ring uniforms, excluding physical texture-unit binding. */
export function bindWebGL2OutdoorStaticShadowUniforms(
	gl: WebGL2RenderingContext,
	uniforms: WebGL2OutdoorStaticShadowUniforms,
	frame: ActiveOutdoorStaticShadowFrame,
	scratch: WebGL2OutdoorStaticShadowUniformScratch,
): void {
	const texelSize = 1 / frame.targets.resolution;
	const ring0TexelWorldSize = Math.max(
		frame.rings[0]?.texelWorldSize ?? 1,
		1e-6,
	);
	for (let index = 0; index < OUTDOOR_STATIC_SHADOW_RING_COUNT; index += 1) {
		const ring = frame.rings[index];
		if (!ring) throw new Error(`Static shadow ring ${index} is missing.`);
		writeMat4ToFloat32Array(ring.lightClip, scratch.lightClip, index * 16);
		const offset = index * 4;
		// Scale Ring 1's normal offset bias proportionally to its larger texel footprint so both
		// rings keep consistent texel-space slope bias without exaggerating Ring 0's offset.
		const ringNormalOffsetBias =
			frame.settings.normalOffsetBias *
			(ring.texelWorldSize / ring0TexelWorldSize);
		scratch.ringBounds[offset] = ring.lightDepthSpan;
		scratch.ringBounds[offset + 1] = ringNormalOffsetBias;
		scratch.ringBounds[offset + 2] = ring.usableRadius;
		scratch.ringBounds[offset + 3] =
			index === 0 ? ring.transitionStart : ring.fadeStart;
	}
	gl.uniform1i(uniforms.depth, OUTDOOR_STATIC_SHADOW_TEXTURE_UNIT);
	gl.uniformMatrix4fv(uniforms.lightClip, false, scratch.lightClip);
	gl.uniform4fv(uniforms.ringBounds, scratch.ringBounds);
	gl.uniform2f(uniforms.cameraXZ, frame.cameraAnchorX, frame.cameraAnchorZ);
	gl.uniform1f(uniforms.texelSize, texelSize);
	gl.uniform1f(uniforms.receiverDepthBias, frame.settings.receiverDepthBias);
	gl.uniform1f(uniforms.filterRadiusTexels, frame.settings.filterRadiusTexels);
	gl.uniform3f(
		uniforms.casterFade,
		frame.settings.casterFadeStartMeters,
		frame.settings.casterFadeEndMeters,
		frame.settings.casterFadeFloor,
	);
	gl.uniform1f(uniforms.strength, frame.settings.strength);
}

/** Bind neutral uniforms when static world shadows are inactive in a shared receiver. */
export function bindWebGL2InactiveOutdoorStaticShadowUniforms(
	gl: WebGL2RenderingContext,
	uniforms: WebGL2OutdoorStaticShadowUniforms,
): void {
	gl.uniform1i(uniforms.depth, OUTDOOR_STATIC_SHADOW_TEXTURE_UNIT);
	gl.uniform1f(uniforms.strength, 0);
}
