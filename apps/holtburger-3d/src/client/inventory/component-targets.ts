import { z } from "zod";
import {
	spellComponentCategorySchema,
	type SpellComponentCategory,
} from "../magic/spell-references";
import { LOCAL_COMMANDS } from "../session/command-catalog";

const unsigned = z.number().int().nonnegative().max(0xffff_ffff);
const targetEditEntrySchema = z.tuple([unsigned.positive(), unsigned]);

/** Component target edits are scoped to the character carried by the host request. */
export const componentTargetChangesSchema = z.discriminatedUnion("kind", [
	z
		.object({
			kind: z.literal("edit"),
			quantities: z.array(targetEditEntrySchema),
		})
		.strict(),
	z.object({ kind: z.literal("clear") }).strict(),
]);
export type ComponentTargetChanges = z.infer<
	typeof componentTargetChangesSchema
>;

/** Saved targets and the world layer's current owned quantities. */
export const componentTargetSnapshotSchema = z
	.object({
		targets: z.array(z.tuple([unsigned, unsigned])),
		stock: z.discriminatedUnion("kind", [
			z
				.object({
					kind: z.literal("ready"),
					quantities: z.record(z.string().regex(/^[1-9]\d*$/), unsigned),
				})
				.strict(),
			z.object({ kind: z.literal("unavailable"), detail: z.string() }).strict(),
		]),
		maxTarget: unsigned.positive(),
	})
	.strict();
export type ComponentTargetSnapshot = z.infer<
	typeof componentTargetSnapshotSchema
>;

/** Optional restrictions for the vendor's fill preview. */
export const vendorFillOptionsSchema = z
	.object({
		category: spellComponentCategorySchema.optional(),
		budget: unsigned.positive().optional(),
	})
	.strict();
export type VendorFillOptions = z.infer<typeof vendorFillOptionsSchema>;

const categories = new Map<string, SpellComponentCategory>([
	["scarab", "scarab"],
	["scarabs", "scarab"],
	["herb", "herb"],
	["herbs", "herb"],
	["powder", "powder"],
	["powders", "powder"],
	["powderedgem", "powder"],
	["powderedgems", "powder"],
	["potion", "potion"],
	["potions", "potion"],
	["alchemicalsubstance", "potion"],
	["alchemicalsubstances", "potion"],
	["talisman", "talisman"],
	["talismans", "talisman"],
	["taper", "taper"],
	["tapers", "taper"],
	["pea", "pea"],
	["peas", "pea"],
] as const);

/** Only exact /fillcomps or @fillcomps commands are claimed by the local dispatcher. */
export function parseFillComponents(
	message: string,
):
	| { kind: "fill"; options: VendorFillOptions }
	| { kind: "clear" }
	| { kind: "error"; message: string }
	| null {
	const [command, first, second, extra] = message
		.trim()
		.toLowerCase()
		.split(/\s+/);
	const { invocations, syntax } = LOCAL_COMMANDS.fillComponents;
	if (command !== `/${invocations[0]}` && command !== `@${invocations[0]}`)
		return null;
	if (first === undefined) return { kind: "fill", options: {} };
	if (first === "clear" && second === undefined) return { kind: "clear" };
	const category = categories.get(first);
	if (category !== undefined && second === undefined)
		return { kind: "fill", options: { category } };
	const budgetText = category === undefined ? first : second;
	if (
		extra === undefined &&
		(category !== undefined || second === undefined) &&
		budgetText !== undefined &&
		/^\d+$/.test(budgetText)
	) {
		const options = vendorFillOptionsSchema.safeParse({
			category,
			budget: Number(budgetText),
		});
		if (options.success) return { kind: "fill", options: options.data };
		return {
			kind: "error",
			message: "The Fill Components budget must be a positive pyreal amount.",
		};
	}
	return {
		kind: "error",
		message: `Use ${syntax} or /${invocations[0]} clear.`,
	};
}
