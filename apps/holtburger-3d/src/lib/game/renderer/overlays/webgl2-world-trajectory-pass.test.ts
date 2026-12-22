import { describe, expect, it, vi } from "vitest";
import { sceneVec3 } from "../../../assets/ac-frame";
import { Mat4, Vec3 } from "../../math/types";
import { PORTAL_PROPAGATION_METADATA_CAPACITY_BYTES } from "../portal/portal-propagation-metadata";
import type { WorldCurveTrajectoryInput } from "../renderer";
import {
	buildTrajectoryGeometry,
	WebGL2WorldTrajectoryPass,
} from "./webgl2-world-trajectory-pass";

function trajectory(
	placements: WorldCurveTrajectoryInput["placements"],
): WorldCurveTrajectoryInput {
	return {
		kind: "curve",
		style: "dashed",
		revision: 7,
		color: [0.08, 0.48, 1, 0.9],
		origin: sceneVec3(new Vec3(10, 2, 30)),
		velocity: [8, 9, 0],
		acceleration: [0, -9.8, 0],
		durationSeconds: 2,
		placements,
	};
}

describe("world trajectory geometry", () => {
	it("tessellates a semantic curve independently of solver ticks", () => {
		const built = buildTrajectoryGeometry(
			trajectory([
				{
					startFraction: 0,
					endFraction: 1,
					renderScopeKey: "outdoor",
				},
			]),
		);

		expect(built.ranges).toEqual([
			{ renderScopeKey: "outdoor", firstInstance: 0, instanceCount: 12 },
		]);
		expect(built.records.length).toBe(12 * 8);
		expect([...built.records.slice(0, 3)]).toEqual([10, 2, 30]);
		expect(built.records.at(-5)).toBeCloseTo(26);
		expect(built.records.at(-4)).toBeCloseTo(0.4);
		expect(built.records.at(-3)).toBeCloseTo(30);
	});

	it("splits exact placement intervals while preserving global dash distance", () => {
		const built = buildTrajectoryGeometry(
			trajectory([
				{
					startFraction: 0,
					endFraction: 0.5,
					renderScopeKey: "outdoor",
				},
				{
					startFraction: 0.5,
					endFraction: 1,
					renderScopeKey: "0xda550100",
				},
			]),
		);

		expect(built.ranges).toEqual([
			{ renderScopeKey: "outdoor", firstInstance: 0, instanceCount: 6 },
			{ renderScopeKey: "0xda550100", firstInstance: 6, instanceCount: 6 },
		]);
		const firstScopeEndDistance = built.records[6 * 8 - 1];
		const secondScopeStartDistance = built.records[6 * 8 + 6];
		expect(secondScopeStartDistance).toBeCloseTo(firstScopeEndDistance ?? -1);
	});
	it("preserves contact corners and each polyline segment's own scope", () => {
		const built = buildTrajectoryGeometry({
			kind: "polyline",
			style: "solid",
			revision: 8,
			color: [1, 0, 0, 1],
			segments: [
				{
					start: sceneVec3(new Vec3(0, 0, 0)),
					end: sceneVec3(new Vec3(3, 0, 0)),
					renderScopeKey: "outdoor",
				},
				{
					start: sceneVec3(new Vec3(3, 0, 0)),
					end: sceneVec3(new Vec3(3, 4, 0)),
					renderScopeKey: "room",
				},
				{
					start: sceneVec3(new Vec3(3, 4, 0)),
					end: sceneVec3(new Vec3(3, 4, 2)),
					renderScopeKey: "outdoor",
				},
			],
		});
		expect(built.ranges).toEqual([
			{ renderScopeKey: "outdoor", firstInstance: 0, instanceCount: 2 },
			{ renderScopeKey: "room", firstInstance: 2, instanceCount: 1 },
		]);
		expect([...built.records]).toEqual([
			0, 0, 0, 3, 0, 0, 0, 3, 3, 4, 0, 3, 4, 2, 7, 9, 3, 0, 0, 3, 4, 0, 3, 7,
		]);
	});

	it("draws indoor segments via selectedRenderDomainOrdinal and honors lineWidth and depthTest", () => {
		let nextId = 1;
		const uniformLocations = new Map<string, WebGLUniformLocation>();
		const uniform1fCalls: Array<{
			location: WebGLUniformLocation;
			value: number;
		}> = [];
		const enabled: number[] = [];
		const disabled: number[] = [];
		const routedKeys: string[] = [];
		const gl = {
			ARRAY_BUFFER: 1,
			BLEND: 2,
			COMPILE_STATUS: 4,
			CULL_FACE: 5,
			DEPTH_TEST: 6,
			DYNAMIC_DRAW: 7,
			FLOAT: 8,
			FRAGMENT_SHADER: 9,
			INVALID_INDEX: 0xffffffff,
			LINK_STATUS: 11,
			ONE_MINUS_SRC_ALPHA: 12,
			SRC_ALPHA: 14,
			TRIANGLES: 15,
			UNIFORM_BLOCK_DATA_SIZE: 16,
			VERTEX_SHADER: 17,
			attachShader: vi.fn(),
			bindBuffer: vi.fn(),
			bindVertexArray: vi.fn(),
			blendFunc: vi.fn(),
			bufferData: vi.fn(),
			compileShader: vi.fn(),
			createBuffer: vi.fn(() => ({ id: nextId++ }) as unknown as WebGLBuffer),
			createProgram: vi.fn(() => ({ id: nextId++ }) as unknown as WebGLProgram),
			createShader: vi.fn(() => ({ id: nextId++ }) as unknown as WebGLShader),
			createVertexArray: vi.fn(
				() => ({ id: nextId++ }) as unknown as WebGLVertexArrayObject,
			),
			deleteBuffer: vi.fn(),
			deleteProgram: vi.fn(),
			deleteShader: vi.fn(),
			deleteVertexArray: vi.fn(),
			depthMask: vi.fn(),
			disable: vi.fn((cap: number) => {
				disabled.push(cap);
			}),
			drawArraysInstanced: vi.fn(),
			enable: vi.fn((cap: number) => {
				enabled.push(cap);
			}),
			enableVertexAttribArray: vi.fn(),
			getActiveUniformBlockParameter: vi.fn(
				() => PORTAL_PROPAGATION_METADATA_CAPACITY_BYTES,
			),
			getProgramInfoLog: vi.fn(() => ""),
			getProgramParameter: vi.fn(() => true),
			getShaderInfoLog: vi.fn(() => ""),
			getShaderParameter: vi.fn(() => true),
			getUniformBlockIndex: vi.fn(() => 0),
			getUniformLocation: vi.fn((_program: WebGLProgram, name: string) => {
				let loc = uniformLocations.get(name);
				if (loc === undefined) {
					loc = { name } as unknown as WebGLUniformLocation;
					uniformLocations.set(name, loc);
				}
				return loc;
			}),
			linkProgram: vi.fn(),
			shaderSource: vi.fn(),
			uniform1f: vi.fn((location: WebGLUniformLocation, value: number) => {
				uniform1fCalls.push({ location, value });
			}),
			uniform1i: vi.fn(),
			uniform2f: vi.fn(),
			uniform3f: vi.fn(),
			uniform4f: vi.fn(),
			uniformMatrix4fv: vi.fn(),
			uniformBlockBinding: vi.fn(),
			useProgram: vi.fn(),
			vertexAttribDivisor: vi.fn(),
			vertexAttribPointer: vi.fn(),
		} as unknown as WebGL2RenderingContext;

		const pass = new WebGL2WorldTrajectoryPass(gl);
		pass.draw(
			{
				kind: "polyline",
				revision: 1,
				color: [0, 1, 1, 1],
				style: "solid",
				lineWidth: 7.5,
				depthTest: false,
				segments: [
					{
						start: sceneVec3(new Vec3(0, 0, 0)),
						end: sceneVec3(new Vec3(1, 0, 0)),
						renderScopeKey: "0x880202c0",
					},
					{
						start: sceneVec3(new Vec3(1, 0, 0)),
						end: sceneVec3(new Vec3(2, 0, 0)),
						renderScopeKey: "0x99990100",
					},
				],
			},
			{
				anchorOrigin: new Vec3(0, 0, 0),
				clipFromAnchor: Mat4.identity(),
				color: [0, 1, 1, 1],
				viewportWidth: 1280,
				viewportHeight: 720,
			},
			{
				visibility: {
					selectedRenderDomainOrdinal: (key) =>
						key === "0x880202c0" ? 0 : null,
				},
				routing: {
					routeDeferredSubmission: (key) => {
						routedKeys.push(key);
					},
				},
			},
		);

		expect(routedKeys).toEqual(["0x880202c0"]);
		expect(gl.drawArraysInstanced).toHaveBeenCalledTimes(1);
		expect(
			uniform1fCalls.find(
				(call) => call.location === uniformLocations.get("uLineWidth"),
			)?.value,
		).toBe(7.5);
		expect(disabled).toContain(gl.DEPTH_TEST);
		expect(enabled).toContain(gl.DEPTH_TEST);
		pass.destroy();
	});
});
