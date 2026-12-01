import { describe, expect, it } from "vitest";
import {
	parseApiStatusInline,
	parseApiStatusMarkdown,
} from "./api-status-markdown";

describe("api status basic markdown parser", () => {
	it("parses bold, italic, underline, strikethrough, and nested combinations", () => {
		expect(
			parseApiStatusInline(
				"**Bold** *italic* __underline__ ~~strike~~ **__both__** ***all*** ~~__both2__~~",
			),
		).toEqual([
			{
				text: "Bold",
				bold: true,
				italic: false,
				underline: false,
				strikethrough: false,
			},
			{
				text: " ",
				bold: false,
				italic: false,
				underline: false,
				strikethrough: false,
			},
			{
				text: "italic",
				bold: false,
				italic: true,
				underline: false,
				strikethrough: false,
			},
			{
				text: " ",
				bold: false,
				italic: false,
				underline: false,
				strikethrough: false,
			},
			{
				text: "underline",
				bold: false,
				italic: false,
				underline: true,
				strikethrough: false,
			},
			{
				text: " ",
				bold: false,
				italic: false,
				underline: false,
				strikethrough: false,
			},
			{
				text: "strike",
				bold: false,
				italic: false,
				underline: false,
				strikethrough: true,
			},
			{
				text: " ",
				bold: false,
				italic: false,
				underline: false,
				strikethrough: false,
			},
			{
				text: "both",
				bold: true,
				italic: false,
				underline: true,
				strikethrough: false,
			},
			{
				text: " ",
				bold: false,
				italic: false,
				underline: false,
				strikethrough: false,
			},
			{
				text: "all",
				bold: true,
				italic: true,
				underline: false,
				strikethrough: false,
			},
			{
				text: " ",
				bold: false,
				italic: false,
				underline: false,
				strikethrough: false,
			},
			{
				text: "both2",
				bold: false,
				italic: false,
				underline: true,
				strikethrough: true,
			},
		]);
	});

	it("preserves escaped and unclosed delimiters literally without dropping text", () => {
		expect(
			parseApiStatusInline("\\*literal\\* \\~tilde\\~ and **unclosed"),
		).toEqual([
			{
				text: "*literal* ~tilde~ and **unclosed",
				bold: false,
				italic: false,
				underline: false,
				strikethrough: false,
			},
		]);
	});

	it("parses paragraphs, bullets, task checkboxes, and numbered lists with custom start", () => {
		const blocks = parseApiStatusMarkdown(
			[
				"**Current:** Area 2 Chasm Jump",
				"Lead jumping to __Z = -12__ ledge",
				"",
				"- [x] ~~Pull Bridge Button~~",
				"- [X] Stage followers",
				"- [ ] **Jump to Ledge Lever**",
				"* Plain bullet note",
				"",
				"3. Slay *Lesser Acolyte #2*",
				"4. Enter Area 3 Gateway",
			].join("\r\n"),
		);

		expect(blocks).toHaveLength(3);
		expect(blocks[0]).toEqual({
			kind: "paragraph",
			lines: [
				[
					{
						text: "Current:",
						bold: true,
						italic: false,
						underline: false,
						strikethrough: false,
					},
					{
						text: " Area 2 Chasm Jump",
						bold: false,
						italic: false,
						underline: false,
						strikethrough: false,
					},
				],
				[
					{
						text: "Lead jumping to ",
						bold: false,
						italic: false,
						underline: false,
						strikethrough: false,
					},
					{
						text: "Z = -12",
						bold: false,
						italic: false,
						underline: true,
						strikethrough: false,
					},
					{
						text: " ledge",
						bold: false,
						italic: false,
						underline: false,
						strikethrough: false,
					},
				],
			],
		});
		expect(blocks[1]).toEqual({
			kind: "bullet-list",
			items: [
				{
					checked: true,
					runs: [
						{
							text: "Pull Bridge Button",
							bold: false,
							italic: false,
							underline: false,
							strikethrough: true,
						},
					],
				},
				{
					checked: true,
					runs: [
						{
							text: "Stage followers",
							bold: false,
							italic: false,
							underline: false,
							strikethrough: false,
						},
					],
				},
				{
					checked: false,
					runs: [
						{
							text: "Jump to Ledge Lever",
							bold: true,
							italic: false,
							underline: false,
							strikethrough: false,
						},
					],
				},
				{
					checked: null,
					runs: [
						{
							text: "Plain bullet note",
							bold: false,
							italic: false,
							underline: false,
							strikethrough: false,
						},
					],
				},
			],
		});
		expect(blocks[2]).toEqual({
			kind: "ordered-list",
			start: 3,
			items: [
				[
					{
						text: "Slay ",
						bold: false,
						italic: false,
						underline: false,
						strikethrough: false,
					},
					{
						text: "Lesser Acolyte #2",
						bold: false,
						italic: true,
						underline: false,
						strikethrough: false,
					},
				],
				[
					{
						text: "Enter Area 3 Gateway",
						bold: false,
						italic: false,
						underline: false,
						strikethrough: false,
					},
				],
			],
		});
	});
});
