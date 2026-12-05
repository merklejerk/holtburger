import { describe, expect, it } from "vitest";
import {
	DEFAULT_ENTITY_TAG_LABEL,
	MAX_ENTITY_TAG_LABEL_LENGTH,
	formatFellowshipEntityTag,
	formatFellowshipEntityUntag,
	formatFellowshipEntityUntagAll,
	normalizeEntityTagLabel,
	parseFellowshipEntityTagMessage,
} from "./entity-tag-protocol";

describe("entity-tag-protocol", () => {
	it("normalizes blank labels to the default exclamation mark and sanitizes brackets/whitespace", () => {
		expect(normalizeEntityTagLabel("")).toEqual({
			kind: "ok",
			label: DEFAULT_ENTITY_TAG_LABEL,
		});
		expect(normalizeEntityTagLabel("   \t ")).toEqual({
			kind: "ok",
			label: DEFAULT_ENTITY_TAG_LABEL,
		});
		expect(normalizeEntityTagLabel("  Kill  [1st]\nnow  ")).toEqual({
			kind: "ok",
			label: "Kill 1st now",
		});
		expect(
			normalizeEntityTagLabel("a".repeat(MAX_ENTITY_TAG_LABEL_LENGTH + 1)),
		).toEqual({
			kind: "too-long",
			maxLength: MAX_ENTITY_TAG_LABEL_LENGTH,
		});
	});

	it("round-trips default, labeled, untag, and clear messages", () => {
		const defaultWire = formatFellowshipEntityTag(
			"Diamond Golem",
			0x80001234,
			"!",
		);
		expect(defaultWire).toBe("[Tag] [Diamond Golem](0x80001234)");
		expect(parseFellowshipEntityTagMessage(defaultWire)).toEqual({
			kind: "tag",
			guid: 0x80001234,
			label: "!",
		});

		const labeledWire = formatFellowshipEntityTag(
			"Diamond Golem",
			0x80001234,
			"Kill 1st",
		);
		expect(labeledWire).toBe("[Tag: Kill 1st] [Diamond Golem](0x80001234)");
		expect(parseFellowshipEntityTagMessage(labeledWire)).toEqual({
			kind: "tag",
			guid: 0x80001234,
			label: "Kill 1st",
		});

		const untagWire = formatFellowshipEntityUntag("Diamond Golem", 0x80001234);
		expect(untagWire).toBe("[Untag] [Diamond Golem](0x80001234)");
		expect(parseFellowshipEntityTagMessage(untagWire)).toEqual({
			kind: "untag",
			guid: 0x80001234,
		});

		const clearWire = formatFellowshipEntityUntagAll();
		expect(clearWire).toBe("[Untag all]");
		expect(parseFellowshipEntityTagMessage(clearWire)).toEqual({
			kind: "clear",
		});
	});

	it("clamps oversized incoming wire labels defensively and rejects malformed or ordinary messages", () => {
		const oversized = "x".repeat(MAX_ENTITY_TAG_LABEL_LENGTH + 15);
		expect(
			parseFellowshipEntityTagMessage(`[Tag: ${oversized}] [Boss](0x00000042)`),
		).toEqual({
			kind: "tag",
			guid: 0x42,
			label: "x".repeat(MAX_ENTITY_TAG_LABEL_LENGTH),
		});

		expect(
			parseFellowshipEntityTagMessage("[Tag] [Zero](0x00000000)"),
		).toBeNull();
		expect(
			parseFellowshipEntityTagMessage("[Tag] [   ](0x00000042)"),
		).toBeNull();
		expect(
			parseFellowshipEntityTagMessage("Hey check out [Tag] [Boss](0x00000042)"),
		).toBeNull();
		expect(
			parseFellowshipEntityTagMessage("[Tag] [Boss](0x00000042) extra"),
		).toBeNull();
		expect(parseFellowshipEntityTagMessage("Regular party chat")).toBeNull();
	});
});
