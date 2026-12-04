import { mat4ToFloat32Array } from "../../math/matrices";
import type { Mat4, Vec3 } from "../../math/types";
import type { EntityShellInput } from "../../runtime/entity-shell-presentation";
import type { SceneNodeId } from "../../scene";
import {
	linkWebGL2Program,
	requireWebGL2Uniform,
} from "../../webgl/shader-program";
import { DYNAMIC_POSE_GLSL } from "../webgl2/dynamic-pose-shader";
import type { WebGL2DynamicPosePages } from "../webgl2/webgl2-dynamic-pose-pages";
import type { PreparedDynamicOpaque } from "../webgl2/webgl2-renderer-types";

const ENTITY_SHELL_VERTEX_SHADER = `#version 300 es
precision highp float;
precision highp int;

layout(location = 0) in vec3 aPosition;
layout(location = 1) in vec3 aNormal;
layout(location = 3) in uint aPartSelector;

${DYNAMIC_POSE_GLSL}
uniform mat4 uClipFromAnchor;
uniform vec3 uLandblockOffset;
uniform float uExtrusionMeters;

out vec3 vAnchorPosition;
out vec3 vWorldNormal;

void main() {
	mat4 sourceToLandblock = dynamicSourceToLandblock(aPartSelector);
	vec4 instanceColor = texelFetch(uPoses, ivec2(4, uFirstPoseRow + int(aPartSelector)), 0);
	vec3 rawNormal = mat3(sourceToLandblock) * aNormal;
	float normalLength = length(rawNormal);
	vec3 unitNormal = normalLength > 1e-5 ? rawNormal / normalLength : vec3(0.0, 1.0, 0.0);
	vec3 anchorPosition =
		(sourceToLandblock * vec4(aPosition, 1.0)).xyz
		+ uLandblockOffset
		+ unitNormal * uExtrusionMeters;
	vAnchorPosition = anchorPosition;
	vWorldNormal = unitNormal;
	gl_Position = instanceColor.a == 0.0
		? vec4(2.0, 2.0, 2.0, 1.0)
		: uClipFromAnchor * vec4(anchorPosition, 1.0);
}
`;

const ENTITY_SHELL_FRAGMENT_SHADER = `#version 300 es
precision highp float;

const float PI = 3.14159265358979323846;
const float TWO_PI = 6.28318530717958647692;

in vec3 vAnchorPosition;
in vec3 vWorldNormal;

uniform vec3 uCameraAnchorPosition;
uniform vec3 uAxisAnchorOrigin;
uniform float uEnvelope;
uniform vec3 uShellColor;
uniform vec3 uShellParams;
uniform vec3 uBandColor;
uniform vec4 uBandParams;

out vec4 outColor;

void main() {
	vec3 normal = normalize(vWorldNormal);
	vec3 viewVector = uCameraAnchorPosition - vAnchorPosition;
	float viewLength = length(viewVector);
	vec3 viewDir = viewLength > 1e-5 ? viewVector / viewLength : vec3(0.0, 0.0, 1.0);
	float ndotv = clamp(abs(dot(normal, viewDir)), 0.0, 1.0);
	float fresnel = pow(1.0 - ndotv, uShellParams.z);

	// Lift the base shell hue slightly toward electric cyan at silhouette edges.
	vec3 shellRgb = mix(uShellColor, vec3(0.55, 0.85, 1.0), fresnel * 0.32);
	float shellAlpha = clamp(uShellParams.x + uShellParams.y * fresnel, 0.0, 1.0);

	// Sweep one vertical band cleanly in character-root cylindrical coordinates.
	vec2 radial = vAnchorPosition.xz - uAxisAnchorOrigin.xz;
	float radialDistance = length(radial);
	float radialMask = smoothstep(0.008, 0.035, radialDistance);
	float azimuth = radialDistance > 1e-5 ? atan(radial.y, radial.x) : 0.0;
	// Positive lag lies behind the leading edge along the rotation direction.
	float lag = mod(uBandParams.x - azimuth + PI, TWO_PI) - PI;
	float coreHalf = uBandParams.z;
	float core = 1.0 - smoothstep(coreHalf * 0.78, coreHalf, abs(lag));
	float trail = uBandParams.w > 1e-4
		? (1.0 - smoothstep(coreHalf * 0.7, coreHalf + uBandParams.w, lag)) * step(0.0, lag)
		: 0.0;

	float coreWeight = core * radialMask;
	float trailWeight = trail * radialMask * 0.38;
	float bandStrength = clamp(max(coreWeight, trailWeight), 0.0, 1.0);

	vec3 finalRgb = mix(
		shellRgb,
		uBandColor,
		clamp(coreWeight + trailWeight * 0.65, 0.0, 1.0)
	);
	float finalAlpha = clamp(max(shellAlpha, uBandParams.y * bandStrength), 0.0, 1.0) * uEnvelope;
	outColor = vec4(finalRgb, finalAlpha);
}
`;

interface EntityShellProgram {
	readonly handle: WebGLProgram;
	readonly clipFromAnchor: WebGLUniformLocation;
	readonly landblockOffset: WebGLUniformLocation;
	readonly extrusionMeters: WebGLUniformLocation;
	readonly poses: WebGLUniformLocation;
	readonly firstPoseRow: WebGLUniformLocation;
	readonly cameraAnchorPosition: WebGLUniformLocation;
	readonly axisAnchorOrigin: WebGLUniformLocation;
	readonly envelope: WebGLUniformLocation;
	readonly shellColor: WebGLUniformLocation;
	readonly shellParams: WebGLUniformLocation;
	readonly bandColor: WebGLUniformLocation;
	readonly bandParams: WebGLUniformLocation;
}

/**
 * Form-fitting translucent shell pass over visible dynamic rigid geometry.
 *
 * Uses a depth-prime followed by depth-equal color shade so overlapping rigid body parts on
 * segmented AC characters blend at most once per screen pixel without requiring a stencil target.
 */
export class WebGL2EntityShellPass {
	readonly #gl: WebGL2RenderingContext;
	readonly #program: EntityShellProgram;
	readonly #matrixScratch = new Float32Array(16);

	constructor(gl: WebGL2RenderingContext) {
		this.#gl = gl;
		this.#program = createEntityShellProgram(gl);
	}

	draw(
		shell: EntityShellInput,
		object: PreparedDynamicOpaque,
		landblockOffset: readonly [number, number, number],
		pose: ReturnType<WebGL2DynamicPosePages<SceneNodeId>["get"]>,
		anchorOrigin: Vec3,
		cameraPosition: Vec3,
		clipFromAnchor: Mat4,
	): void {
		if (shell.envelope <= 0 || object.ranges.length === 0) return;
		const gl = this.#gl;
		const program = this.#program;
		const tuning = shell.tuning;

		gl.useProgram(program.handle);
		gl.uniformMatrix4fv(
			program.clipFromAnchor,
			false,
			mat4ToFloat32Array(clipFromAnchor, this.#matrixScratch),
		);
		gl.uniform3f(
			program.landblockOffset,
			landblockOffset[0],
			landblockOffset[1],
			landblockOffset[2],
		);
		gl.uniform1f(program.extrusionMeters, tuning.extrusionMeters);
		gl.uniform3f(
			program.cameraAnchorPosition,
			cameraPosition.x - anchorOrigin.x,
			cameraPosition.y - anchorOrigin.y,
			cameraPosition.z - anchorOrigin.z,
		);
		gl.uniform3f(
			program.axisAnchorOrigin,
			shell.axisOrigin.x - anchorOrigin.x,
			shell.axisOrigin.y - anchorOrigin.y,
			shell.axisOrigin.z - anchorOrigin.z,
		);
		gl.uniform1f(program.envelope, shell.envelope);
		gl.uniform3f(
			program.shellColor,
			tuning.shellColor[0],
			tuning.shellColor[1],
			tuning.shellColor[2],
		);
		gl.uniform3f(
			program.shellParams,
			tuning.shellBaseOpacity,
			tuning.shellRimOpacity,
			tuning.fresnelPower,
		);
		gl.uniform3f(
			program.bandColor,
			tuning.bandColor[0],
			tuning.bandColor[1],
			tuning.bandColor[2],
		);
		gl.uniform4f(
			program.bandParams,
			shell.bandAngleRadians,
			tuning.bandOpacity,
			tuning.bandCoreHalfWidthRadians,
			tuning.bandTrailWidthRadians,
		);

		gl.activeTexture(gl.TEXTURE0);
		gl.bindTexture(gl.TEXTURE_2D, pose.texture);
		gl.bindSampler(0, null);
		gl.uniform1i(program.poses, 0);
		gl.uniform1i(program.firstPoseRow, pose.firstRow);

		gl.bindVertexArray(object.geometry.vertexArray);
		gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, object.appearance.indexBuffer);
		gl.enable(gl.DEPTH_TEST);
		gl.enable(gl.CULL_FACE);

		// Step 1: prime depth with the closest extruded shell surface so internal limb overlaps
		// cannot double-blend in Step 2.
		gl.colorMask(false, false, false, false);
		gl.depthFunc(gl.LEQUAL);
		gl.depthMask(true);
		gl.disable(gl.BLEND);
		drawObjectRanges(gl, object);

		// Step 2: shade only the winning frontmost shell fragments.
		gl.colorMask(true, true, true, true);
		gl.depthFunc(gl.EQUAL);
		gl.depthMask(false);
		gl.enable(gl.BLEND);
		gl.blendFuncSeparate(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA, gl.ZERO, gl.ONE);
		drawObjectRanges(gl, object);

		gl.bindTexture(gl.TEXTURE_2D, null);
		gl.bindVertexArray(null);
		gl.depthFunc(gl.LEQUAL);
		gl.depthMask(true);
		gl.disable(gl.BLEND);
		gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);
	}

	destroy(): void {
		this.#gl.deleteProgram(this.#program.handle);
	}
}

function drawObjectRanges(
	gl: WebGL2RenderingContext,
	object: PreparedDynamicOpaque,
): void {
	let activeCull: "back" | "front" | null = null;
	for (const span of object.ranges) {
		const range = object.appearance.plan.physicalRanges[span.rangeIndex];
		if (range === undefined)
			throw new Error("Entity shell span lost its physical range.");
		if (range.batch.cullFace !== activeCull) {
			activeCull = range.batch.cullFace;
			gl.cullFace(activeCull === "front" ? gl.FRONT : gl.BACK);
		}
		gl.drawElements(
			gl.TRIANGLES,
			span.indexCount,
			gl.UNSIGNED_INT,
			range.indexStart * Uint32Array.BYTES_PER_ELEMENT,
		);
	}
}

function createEntityShellProgram(
	gl: WebGL2RenderingContext,
): EntityShellProgram {
	const handle = linkWebGL2Program(
		gl,
		"entity shell",
		ENTITY_SHELL_VERTEX_SHADER,
		ENTITY_SHELL_FRAGMENT_SHADER,
	);
	return {
		handle,
		clipFromAnchor: requireWebGL2Uniform(gl, handle, "uClipFromAnchor"),
		landblockOffset: requireWebGL2Uniform(gl, handle, "uLandblockOffset"),
		extrusionMeters: requireWebGL2Uniform(gl, handle, "uExtrusionMeters"),
		poses: requireWebGL2Uniform(gl, handle, "uPoses"),
		firstPoseRow: requireWebGL2Uniform(gl, handle, "uFirstPoseRow"),
		cameraAnchorPosition: requireWebGL2Uniform(
			gl,
			handle,
			"uCameraAnchorPosition",
		),
		axisAnchorOrigin: requireWebGL2Uniform(gl, handle, "uAxisAnchorOrigin"),
		envelope: requireWebGL2Uniform(gl, handle, "uEnvelope"),
		shellColor: requireWebGL2Uniform(gl, handle, "uShellColor"),
		shellParams: requireWebGL2Uniform(gl, handle, "uShellParams"),
		bandColor: requireWebGL2Uniform(gl, handle, "uBandColor"),
		bandParams: requireWebGL2Uniform(gl, handle, "uBandParams"),
	};
}
