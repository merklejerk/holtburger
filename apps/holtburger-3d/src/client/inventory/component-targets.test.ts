import { describe, expect, it } from "vitest";
import { parseFillComponents } from "./component-targets";

describe("fill components chat", () => {
	it.each([
		["/fillcomps", { kind: "fill", options: {} }],
		["@FillComps Scarabs", { kind: "fill", options: { category: "scarab" } }],
		["/fillcomps 450", { kind: "fill", options: { budget: 450 } }],
		[
			"/fillcomps powderedgems 25",
			{ kind: "fill", options: { category: "powder", budget: 25 } },
		],
		["/fillcomps clear", { kind: "clear" }],
		["/fillcompsother", null],
	])("parses %s", (message, result) => {
		expect(parseFillComponents(message)).toEqual(result);
	});

	it.each([
		"/fillcomps unknown",
		"/fillcomps tapers 0",
		"/fillcomps 10 tapers",
		"/fillcomps clear 50",
		"/fillcomps tapers 4294967296",
	])("reports malformed local command %s", (message) =>
		expect(parseFillComponents(message)?.kind).toBe("error"),
	);
});
