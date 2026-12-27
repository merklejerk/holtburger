import { describe, expect, it } from "vitest";
import { validatePluginSurfaceSpec } from "./plugin-ui-contract";

describe("validatePluginSurfaceSpec", () => {
	it("rejects duplicate keyed-list identities and excessive nesting depth before rendering", () => {
		const base = {
			surfaceId: "main",
			mode: "window",
			title: "Safety",
		};
		expect(() =>
			validatePluginSurfaceSpec({
				...base,
				tree: {
					kind: "table",
					columns: [{ key: "a", label: "A" }],
					rows: [
						{ id: "dup", cells: { a: "1" } },
						{ id: "dup", cells: { a: "2" } },
					],
				},
			}),
		).toThrow(/Duplicate table row id/);

		expect(() =>
			validatePluginSurfaceSpec({
				...base,
				tree: {
					kind: "table",
					columns: [
						{ key: "dup", label: "A" },
						{ key: "dup", label: "B" },
					],
					rows: [],
				},
			}),
		).toThrow(/Duplicate table column key/);

		expect(() =>
			validatePluginSurfaceSpec({
				...base,
				tree: {
					kind: "tabs",
					active: "t1",
					tabs: [
						{ id: "t1", label: "One", body: { kind: "divider" } },
						{ id: "t1", label: "Two", body: { kind: "divider" } },
					],
				},
			}),
		).toThrow(/Duplicate tab id/);

		expect(() =>
			validatePluginSurfaceSpec({
				...base,
				tree: {
					kind: "select",
					value: "a",
					onChange: "pick",
					options: [
						{ value: "a", label: "A" },
						{ value: "a", label: "A2" },
					],
				},
			}),
		).toThrow(/Duplicate select option value/);

		expect(() =>
			validatePluginSurfaceSpec({
				...base,
				tree: {
					kind: "col",
					children: [
						{ kind: "text", key: "k", text: "1" },
						{ kind: "text", key: "k", text: "2" },
					],
				},
			}),
		).toThrow(/Duplicate sibling key/);

		let deep: Record<string, unknown> = { kind: "divider" };
		for (let i = 0; i < 40; i += 1) {
			deep = { kind: "col", children: [deep] };
		}
		expect(() => validatePluginSurfaceSpec({ ...base, tree: deep })).toThrow(
			/maximum nesting depth/,
		);
	});
});
