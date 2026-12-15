import { describe, expect, it } from "vitest";
import { WebGL2DeviceStateApplicator } from "./webgl2-device-state-applicator";

describe("WebGL2DeviceStateApplicator", () => {
	it("skips repeated program, cull, blend, texture, sampler, active-unit, and VAO calls", () => {
		const fixture = createFixture();
		const state = new WebGL2DeviceStateApplicator(fixture.gl);
		const binding = { sampler: fixture.samplerA, texture: fixture.textureA };

		expect(state.applyProgram(fixture.programA)).toBe(true);
		state.applyCullFace("back");
		state.applyBlend({ destination: "one", source: "src-alpha" });
		expect(state.applyTextureUnit(0, binding)).toBe(true);
		state.applyVertexArray(fixture.vertexArrayA);
		expect(state.applyProgram(fixture.programA)).toBe(false);
		state.applyCullFace("back");
		state.applyBlend({ destination: "one", source: "src-alpha" });
		expect(state.applyTextureUnit(0, binding)).toBe(false);
		state.applyVertexArray(fixture.vertexArrayA);

		expect(fixture.calls).toEqual([
			"useProgram:a",
			"enable:1",
			"cullFace:2",
			"enable:5",
			"blendFunc:7:6",
			"activeTexture:10",
			"bindTexture:9:a",
			"bindSampler:0:a",
			"bindVertexArray:a",
		]);
	});

	it("accumulates source-over canvas coverage independently from material RGB factors", () => {
		const fixture = createFixture();
		const state = new WebGL2DeviceStateApplicator(fixture.gl, "coverage");

		state.applyBlend({
			destination: "one-minus-src-alpha",
			source: "src-alpha",
		});

		expect(fixture.calls).toEqual(["enable:5", "blendFuncSeparate:7:8:6:8"]);
	});

	it("accumulates encoded additive emission coverage", () => {
		const fixture = createFixture();
		const state = new WebGL2DeviceStateApplicator(fixture.gl, "coverage");

		state.applyBlend({ destination: "one", source: "src-alpha" });

		expect(fixture.calls).toEqual(["enable:5", "blendFuncSeparate:7:6:6:8"]);
	});

	it("applies texture-only and sampler-only changes without redundant active-unit calls", () => {
		const fixture = createFixture();
		const state = new WebGL2DeviceStateApplicator(fixture.gl);

		state.applyTextureUnit(1, {
			sampler: fixture.samplerA,
			texture: fixture.textureA,
		});
		expect(
			state.applyTextureUnit(1, {
				sampler: fixture.samplerB,
				texture: fixture.textureA,
			}),
		).toBe(false);
		expect(
			state.applyTextureUnit(1, {
				sampler: fixture.samplerB,
				texture: fixture.textureB,
			}),
		).toBe(true);

		expect(fixture.calls).toEqual([
			"activeTexture:11",
			"bindTexture:9:a",
			"bindSampler:1:a",
			"bindSampler:1:b",
			"bindTexture:9:b",
		]);
	});

	it("tracks array textures and samplers on their shared physical unit", () => {
		const fixture = createFixture();
		const state = new WebGL2DeviceStateApplicator(fixture.gl);

		expect(
			state.applyTextureUnit(7, {
				sampler: fixture.samplerA,
				texture: fixture.textureB,
			}),
		).toBe(true);
		expect(state.applyTextureArrayUnit(7, fixture.textureA)).toBe(true);
		// Restoring the same 2D binding must still restore the sampler cleared by the array path.
		expect(
			state.applyTextureUnit(7, {
				sampler: fixture.samplerA,
				texture: fixture.textureB,
			}),
		).toBe(false);
		// Likewise, an unchanged array texture must still clear the sampler again.
		expect(state.applyTextureArrayUnit(7, fixture.textureA)).toBe(false);

		expect(fixture.calls).toEqual([
			"activeTexture:17",
			"bindTexture:9:b",
			"bindSampler:7:a",
			"bindTexture:12:a",
			"bindSampler:7:null",
			"bindSampler:7:a",
			"bindSampler:7:null",
		]);
	});

	it("reapplies every required value after invalidation", () => {
		const fixture = createFixture();
		const state = new WebGL2DeviceStateApplicator(fixture.gl);
		const apply = () => {
			state.applyProgram(fixture.programA);
			state.applyCullFace("front");
			state.applyBlend(null);
			state.applyPolygonOffset({ factor: -0.5, units: -2 });
			state.applyTextureUnit(2, {
				sampler: fixture.samplerA,
				texture: fixture.textureA,
			});
			state.applyVertexArray(fixture.vertexArrayA);
		};

		apply();
		state.invalidate();
		apply();

		expect(fixture.calls.slice(0, 10)).toEqual(fixture.calls.slice(10));
	});

	it("skips redundant polygon offset calls and updates only when enablement or parameters change", () => {
		const fixture = createFixture();
		const state = new WebGL2DeviceStateApplicator(fixture.gl);

		state.applyPolygonOffset(null);
		state.applyPolygonOffset(null);
		state.applyPolygonOffset({ factor: -0.5, units: -2 });
		state.applyPolygonOffset({ factor: -0.5, units: -2 });
		state.applyPolygonOffset({ factor: 0, units: -2 });
		state.applyPolygonOffset(null);
		// Re-enabling the same parameters must re-enable POLYGON_OFFSET_FILL without re-uploading
		// unchanged factor/units.
		state.applyPolygonOffset({ factor: 0, units: -2 });

		expect(fixture.calls).toEqual([
			"disable:14",
			"enable:14",
			"polygonOffset:-0.5:-2",
			"polygonOffset:0:-2",
			"disable:14",
			"enable:14",
		]);
	});

	it("issues a uniform once and skips it while the value is unchanged", () => {
		const fixture = createFixture();
		const state = new WebGL2DeviceStateApplicator(fixture.gl);

		expect(state.applyUniform1i(fixture.locationA, 1)).toBe(true);
		expect(state.applyUniform1i(fixture.locationA, 1)).toBe(false);
		expect(state.applyUniform1i(fixture.locationA, 2)).toBe(true);
		expect(state.applyUniform4f(fixture.locationB, 1, 2, 3, 4)).toBe(true);
		expect(state.applyUniform4f(fixture.locationB, 1, 2, 3, 4)).toBe(false);
		// Only the last component differs, so a component-wise comparison must still upload.
		expect(state.applyUniform4f(fixture.locationB, 1, 2, 3, 5)).toBe(true);

		expect(fixture.calls).toEqual([
			"uniform1i:ua:1",
			"uniform1i:ua:2",
			"uniform4f:ub:1,2,3,4",
			"uniform4f:ub:1,2,3,5",
		]);
	});

	it("keeps uniform values across a program switch, because GL retains them per program", () => {
		const fixture = createFixture();
		const state = new WebGL2DeviceStateApplicator(fixture.gl);

		state.applyProgram(fixture.programA);
		expect(state.applyUniform1f(fixture.locationA, 0.5)).toBe(true);
		state.applyProgram(fixture.programB);
		state.applyProgram(fixture.programA);
		// Locations are per-program objects, so returning to a program must not re-upload a value
		// the driver still holds.
		expect(state.applyUniform1f(fixture.locationA, 0.5)).toBe(false);
	});

	it("retains each program's view and lighting facts across shader switches", () => {
		const fixture = createFixture();
		const state = new WebGL2DeviceStateApplicator(fixture.gl);
		const firstView = {};
		const secondView = {};
		state.applyProgram(fixture.programA);
		expect(state.applyViewStamp(firstView)).toBe(true);
		expect(state.applyLightingRole("outdoor-object")).toBe(true);
		expect(state.applyStaticLightScope("landblock-a")).toBe(true);
		state.applyProgram(fixture.programB);
		expect(state.applyViewStamp(firstView)).toBe(true);
		state.applyProgram(fixture.programA);
		expect(state.applyViewStamp(firstView)).toBe(false);
		expect(state.applyLightingRole("outdoor-object")).toBe(false);
		expect(state.applyStaticLightScope("landblock-a")).toBe(false);
		expect(state.applyViewStamp(secondView)).toBe(true);
		expect(state.applyLightingRole("outdoor-object")).toBe(true);
	});

	it("tracks index buffers per vertex array and forgets external mutations", () => {
		const fixture = createFixture();
		const state = new WebGL2DeviceStateApplicator(fixture.gl);
		state.applyVertexArray(fixture.vertexArrayA);
		state.applyElementArrayBuffer(fixture.bufferA);
		state.applyElementArrayBuffer(fixture.bufferA);
		state.applyVertexArray(fixture.vertexArrayB);
		state.applyElementArrayBuffer(fixture.bufferA);
		state.applyVertexArray(fixture.vertexArrayA);
		state.applyElementArrayBuffer(fixture.bufferB);
		state.invalidate();
		state.applyVertexArray(fixture.vertexArrayA);
		state.applyElementArrayBuffer(fixture.bufferB);
		expect(
			fixture.calls.filter((call) => call.startsWith("bindBuffer")),
		).toEqual([
			"bindBuffer:13:a",
			"bindBuffer:13:a",
			"bindBuffer:13:b",
			"bindBuffer:13:b",
		]);
	});

	it("treats an unseen location as changed and does not confuse zero with negative zero", () => {
		const fixture = createFixture();
		const state = new WebGL2DeviceStateApplicator(fixture.gl);

		expect(state.applyUniform1f(fixture.locationA, 0)).toBe(true);
		// -0 and 0 are the same uniform value; a NaN-seeded slot must not report them as different.
		expect(state.applyUniform1f(fixture.locationA, -0)).toBe(false);
	});

	it("compares every matrix component rather than the buffer identity", () => {
		const fixture = createFixture();
		const state = new WebGL2DeviceStateApplicator(fixture.gl);
		const scratch = new Float32Array(16);
		scratch[0] = 1;

		expect(state.applyUniformMatrix4fv(fixture.locationA, scratch)).toBe(true);
		// The renderer reuses one scratch buffer, so identity comparison would wrongly skip here.
		expect(state.applyUniformMatrix4fv(fixture.locationA, scratch)).toBe(false);
		scratch[15] = 2;
		expect(state.applyUniformMatrix4fv(fixture.locationA, scratch)).toBe(true);
	});

	it("compares the full configurable-width vec4 array", () => {
		const fixture = createFixture();
		const state = new WebGL2DeviceStateApplicator(fixture.gl);
		const records = new Float32Array(128);

		expect(state.applyUniform4fv(fixture.locationA, records)).toBe(true);
		expect(state.applyUniform4fv(fixture.locationA, records)).toBe(false);
		records[127] = 2;
		expect(state.applyUniform4fv(fixture.locationA, records)).toBe(true);
		expect(fixture.calls).toEqual(["uniform4fv:ua:0:0", "uniform4fv:ua:0:2"]);
	});
});

function createFixture() {
	const calls: string[] = [];
	const identities = {
		bufferA: { name: "a" } as WebGLBuffer,
		bufferB: { name: "b" } as WebGLBuffer,
		programA: { name: "a" } as WebGLProgram,
		programB: { name: "b" } as WebGLProgram,
		samplerA: { name: "a" } as WebGLSampler,
		samplerB: { name: "b" } as WebGLSampler,
		textureA: { name: "a" } as WebGLTexture,
		textureB: { name: "b" } as WebGLTexture,
		vertexArrayA: { name: "a" } as WebGLVertexArrayObject,
		vertexArrayB: { name: "b" } as WebGLVertexArrayObject,
		locationA: { name: "ua" } as WebGLUniformLocation,
		locationB: { name: "ub" } as WebGLUniformLocation,
	};
	const named = (
		value:
			| null
			| WebGLProgram
			| WebGLBuffer
			| WebGLSampler
			| WebGLTexture
			| WebGLUniformLocation
			| WebGLVertexArrayObject,
	) =>
		value === null
			? "null"
			: (value as unknown as { readonly name: string }).name;
	const gl = {
		BACK: 2,
		BLEND: 5,
		CULL_FACE: 1,
		FRONT: 3,
		ONE: 6,
		ONE_MINUS_SRC_ALPHA: 8,
		POLYGON_OFFSET_FILL: 14,
		SRC_ALPHA: 7,
		ELEMENT_ARRAY_BUFFER: 13,
		TEXTURE0: 10,
		TEXTURE_2D: 9,
		TEXTURE_2D_ARRAY: 12,
		activeTexture: (unit: number) => calls.push(`activeTexture:${unit}`),
		bindSampler: (unit: number, sampler: WebGLSampler | null) =>
			calls.push(`bindSampler:${unit}:${named(sampler)}`),
		bindTexture: (target: number, texture: WebGLTexture) =>
			calls.push(`bindTexture:${target}:${named(texture)}`),
		bindBuffer: (target: number, buffer: WebGLBuffer) =>
			calls.push(`bindBuffer:${target}:${named(buffer)}`),
		bindVertexArray: (vertexArray: WebGLVertexArrayObject) =>
			calls.push(`bindVertexArray:${named(vertexArray)}`),
		blendFunc: (source: number, destination: number) =>
			calls.push(`blendFunc:${source}:${destination}`),
		blendFuncSeparate: (
			sourceRgb: number,
			destinationRgb: number,
			sourceAlpha: number,
			destinationAlpha: number,
		) =>
			calls.push(
				`blendFuncSeparate:${sourceRgb}:${destinationRgb}:${sourceAlpha}:${destinationAlpha}`,
			),
		cullFace: (face: number) => calls.push(`cullFace:${face}`),
		disable: (capability: number) => calls.push(`disable:${capability}`),
		enable: (capability: number) => calls.push(`enable:${capability}`),
		polygonOffset: (factor: number, units: number) =>
			calls.push(`polygonOffset:${factor}:${units}`),
		useProgram: (program: WebGLProgram) =>
			calls.push(`useProgram:${named(program)}`),
		uniform1f: (location: WebGLUniformLocation, value: number) =>
			calls.push(`uniform1f:${named(location)}:${value}`),
		uniform1i: (location: WebGLUniformLocation, value: number) =>
			calls.push(`uniform1i:${named(location)}:${value}`),
		uniform3f: (location: WebGLUniformLocation, ...values: number[]) =>
			calls.push(`uniform3f:${named(location)}:${values.join(",")}`),
		uniform4f: (location: WebGLUniformLocation, ...values: number[]) =>
			calls.push(`uniform4f:${named(location)}:${values.join(",")}`),
		uniform4fv: (location: WebGLUniformLocation, values: Float32Array) =>
			calls.push(
				`uniform4fv:${named(location)}:${values[0]}:${values[values.length - 1]}`,
			),
		uniformMatrix4fv: (
			location: WebGLUniformLocation,
			_transpose: boolean,
			value: Float32Array,
		) => calls.push(`uniformMatrix4fv:${named(location)}:${value[0]}`),
	} as unknown as WebGL2RenderingContext;
	return { calls, gl, ...identities };
}
