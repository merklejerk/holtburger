import { describe, expect, it } from "vitest";
import { entityFacts } from "../world/entity-mirror.test-support";
import type {
	ClientEntityFacts,
	ClientEntityRead,
} from "../world/entity-mirror";
import {
	CHAT_TEMPLATE_EMPTY_VALUE,
	expandChatTemplates,
	resolveChatTemplateEntity,
	type ChatTemplateContext,
} from "./chat-templates";

function currentEntities(...entities: ClientEntityFacts[]): ClientEntityRead {
	return {
		kind: "current",
		level: {
			playerGuid: 0x50000001,
			revision: 1,
			projectileSupply: { kind: "not-applicable" },
			player: { pyrealBalance: null, burden: null, aetheriaActivation: null },
			worldContainer: { kind: "closed" },
			entities: new Map(entities.map((entity) => [entity.guid, entity])),
		},
	};
}

const fullContext: ChatTemplateContext = {
	selected: { guid: 0x80000042, name: "Diamond Golem" },
	combatTarget: { guid: 0x80000099, name: "Olthoi Noble" },
	self: { guid: 0x50000001, name: "Aun'Merkle" },
};

const emptyContext: ChatTemplateContext = {
	selected: null,
	combatTarget: null,
	self: null,
};

describe("expandChatTemplates", () => {
	it("expands %s, %c, and %m to clickable entity tags", () => {
		expect(
			expandChatTemplates("/f %m pulling %s (fighting %c)!", fullContext),
		).toBe(
			"/f [Aun'Merkle](0x50000001) pulling [Diamond Golem](0x80000042) (fighting [Olthoi Noble](0x80000099))!",
		);
	});

	it("substitutes <none> when an entity token has no live target", () => {
		expect(expandChatTemplates("%s / %c / %m", emptyContext)).toBe(
			`${CHAT_TEMPLATE_EMPTY_VALUE} / ${CHAT_TEMPLATE_EMPTY_VALUE} / ${CHAT_TEMPLATE_EMPTY_VALUE}`,
		);
	});

	it("unescapes %% to a literal % without re-expanding following tokens", () => {
		expect(expandChatTemplates("%%s %%c %%m %%%s 100%%", fullContext)).toBe(
			"%s %c %m %[Diamond Golem](0x80000042) 100%",
		);
	});

	it("passes lone %, unrecognized tokens, and mid-word sequences through untouched", () => {
		expect(
			expandChatTemplates(
				"100% done, 50% off, 50%crit, %score, %mana, %x, trailing %",
				fullContext,
			),
		).toBe("100% done, 50% off, 50%crit, %score, %mana, %x, trailing %");
	});

	it("expands tokens adjacent to punctuation and never re-scans entity names", () => {
		const context: ChatTemplateContext = {
			selected: { guid: 0x1, name: "100%c %%m %s" },
			combatTarget: { guid: 0x2, name: null },
			self: null,
		};
		expect(expandChatTemplates("(%s)'s target: %c!", context)).toBe(
			"([100%c %%m %s](0x00000001))'s target: [Entity](0x00000002)!",
		);
	});
});

describe("resolveChatTemplateEntity", () => {
	it("reads known names from current world facts and falls back cleanly when pending", () => {
		const known = entityFacts(0x80000010, {
			description: {
				...entityFacts(0x80000010).description,
				kind: "known",
				name: "Drudge Skulker",
			} as Extract<ClientEntityFacts["description"], { kind: "known" }>,
		});
		const pending = entityFacts(0x80000011, {
			description: { kind: "pending" },
		});
		const read = currentEntities(known, pending);
		expect(resolveChatTemplateEntity(0x80000010, read)).toEqual({
			guid: 0x80000010,
			name: "Drudge Skulker",
		});
		expect(resolveChatTemplateEntity(0x80000011, read)).toEqual({
			guid: 0x80000011,
			name: null,
		});
		expect(
			resolveChatTemplateEntity(0x50000001, { kind: "pending" }, "SessionName"),
		).toEqual({
			guid: 0x50000001,
			name: "SessionName",
		});
		expect(resolveChatTemplateEntity(null, read)).toBeNull();
		expect(resolveChatTemplateEntity(0, read)).toBeNull();
	});
});
