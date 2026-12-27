import { describe, expect, it } from "vitest";
import { pluginSurfaceKey, PluginUiStore } from "./plugin-ui-store";

describe("PluginUiStore", () => {
	it("instances independent placements per plugin surface and persists placement/visibility across restarts", () => {
		let persisted: Record<string, unknown> = {};
		const store = new PluginUiStore({
			initialStates: {},
			onPersist: (next) => {
				persisted = next;
			},
		});
		store.applySurfaceUpdate({
			kind: "upsert",
			pluginId: "oracle",
			spec: {
				surfaceId: "main",
				mode: "window",
				title: "Oracle",
				tree: { kind: "text", text: "v1" },
			},
		});
		store.applySurfaceUpdate({
			kind: "upsert",
			pluginId: "vitals",
			spec: {
				surfaceId: "hud",
				mode: "overlay",
				title: "Vitals",
				clickThrough: true,
				tree: { kind: "text", text: "100%" },
			},
		});

		const surfaces = store.listSurfaces();
		expect(surfaces).toHaveLength(2);
		const oracleKey = pluginSurfaceKey("oracle", "main");
		const customPlacement = {
			horizontal: { alignment: "start" as const, offset: 80 },
			vertical: { alignment: "start" as const, offset: 120 },
			preferredWidth: 500,
			preferredHeight: 540,
		};
		store.setSurfacePlacement(oracleKey, customPlacement);
		store.setSurfaceVisible(oracleKey, false);

		// Simulate hot-reload surface replacement: placement & user visibility survive.
		store.applySurfaceUpdate({
			kind: "upsert",
			pluginId: "oracle",
			spec: {
				surfaceId: "main",
				mode: "window",
				title: "Oracle v2",
				tree: { kind: "text", text: "v2" },
			},
		});

		const updated = store.listSurfaces().find((s) => s.key === oracleKey);
		expect(updated?.spec.title).toBe("Oracle v2");
		expect(updated?.placement).toEqual(customPlacement);
		expect(updated?.visible).toBe(false);
		expect(persisted).toEqual({
			[oracleKey]: { placement: customPlacement, visible: false },
		});

		// A fresh store hydrated with persisted settings restores placement & visibility.
		const restarted = new PluginUiStore({
			initialStates: persisted as Record<
				string,
				{ placement: typeof customPlacement; visible: boolean }
			>,
		});
		restarted.applySurfaceUpdate({
			kind: "upsert",
			pluginId: "oracle",
			spec: {
				surfaceId: "main",
				mode: "window",
				title: "Oracle Restarted",
				tree: { kind: "text", text: "v3" },
			},
		});
		const restored = restarted.listSurfaces().find((s) => s.key === oracleKey);
		expect(restored?.placement).toEqual(customPlacement);
		expect(restored?.visible).toBe(false);

		// Removing one plugin's surfaces leaves sibling plugins intact.
		store.applySurfaceUpdate({
			kind: "remove",
			pluginId: "oracle",
			surfaceId: null,
		});
		expect(store.listSurfaces().map((s) => s.pluginId)).toEqual(["vitals"]);
	});

	it("preserves sibling overlay/window placements when toggling visibility or disabling/re-enabling plugins", () => {
		let persisted: Record<
			string,
			{
				placement: {
					horizontal: { alignment: "start" | "center" | "end"; offset: number };
					vertical: { alignment: "start" | "center" | "end"; offset: number };
					preferredWidth: number;
					preferredHeight: number;
				};
				visible: boolean;
			}
		> = {};
		const store = new PluginUiStore({
			initialStates: {},
			onPersist: (next) => {
				persisted = next;
				// Mirror ClientGameplayView's reactive sync effect whenever settings update.
				store.syncPersistedStates(next);
			},
		});

		const vitalsSpec = {
			surfaceId: "hud",
			mode: "overlay" as const,
			title: "Session Vitals",
			tree: { kind: "text" as const, text: "vitals" },
		};
		const xpSpec = {
			surfaceId: "xp-strip",
			mode: "overlay" as const,
			title: "XP Tracker",
			tree: { kind: "text" as const, text: "xp" },
		};

		store.applySurfaceUpdate({
			kind: "upsert",
			pluginId: "vitals-overlay",
			spec: vitalsSpec,
		});
		store.applySurfaceUpdate({
			kind: "upsert",
			pluginId: "loot-and-xp-tools",
			spec: xpSpec,
		});

		const vitalsKey = pluginSurfaceKey("vitals-overlay", "hud");
		const xpKey = pluginSurfaceKey("loot-and-xp-tools", "xp-strip");
		const initialVitalsPlacement = store
			.listSurfaces()
			.find((s) => s.key === vitalsKey)?.placement;
		const initialXpPlacement = store
			.listSurfaces()
			.find((s) => s.key === xpKey)?.placement;
		expect(initialVitalsPlacement).toBeDefined();
		expect(initialXpPlacement).toBeDefined();
		expect(initialVitalsPlacement?.vertical.offset).not.toBe(
			initialXpPlacement?.vertical.offset,
		);

		// Toggling visibility on vitals must NOT teleport unsaved xp-strip onto vitals's slot.
		store.toggleSurfaceVisible(vitalsKey);
		expect(
			store.listSurfaces().find((s) => s.key === xpKey)?.placement,
		).toEqual(initialXpPlacement);
		store.toggleSurfaceVisible(vitalsKey);
		expect(
			store.listSurfaces().find((s) => s.key === xpKey)?.placement,
		).toEqual(initialXpPlacement);

		// Disabling and re-enabling an unsaved overlay must NOT land on top of an active sibling.
		store.applySurfaceUpdate({
			kind: "remove",
			pluginId: "loot-and-xp-tools",
			surfaceId: null,
		});
		store.applySurfaceUpdate({
			kind: "upsert",
			pluginId: "loot-and-xp-tools",
			spec: xpSpec,
		});
		expect(
			store.listSurfaces().find((s) => s.key === xpKey)?.placement.vertical
				.offset,
		).not.toBe(initialVitalsPlacement?.vertical.offset);

		// Explicit full HUD layout reset (empty persisted map) re-stacks without overlap.
		expect(Object.keys(persisted).length).toBeGreaterThan(0);
		store.syncPersistedStates({});
		const afterResetVitals = store
			.listSurfaces()
			.find((s) => s.key === vitalsKey)?.placement;
		const afterResetXp = store
			.listSurfaces()
			.find((s) => s.key === xpKey)?.placement;
		expect(afterResetVitals?.vertical.offset).not.toBe(
			afterResetXp?.vertical.offset,
		);
	});

	it("prunes persisted surface entries belonging to uninstalled plugins without noisy notifications", () => {
		const savedPlacement = {
			horizontal: { alignment: "start" as const, offset: 40 },
			vertical: { alignment: "start" as const, offset: 200 },
			preferredWidth: 300,
			preferredHeight: 160,
		};
		let persisted: Record<string, unknown> = {
			"kept.plugin:hud": { placement: savedPlacement, visible: true },
			"removed.plugin:main": { placement: savedPlacement, visible: false },
		};
		const store = new PluginUiStore({
			initialStates: persisted as Record<
				string,
				{ placement: typeof savedPlacement; visible: boolean }
			>,
			onPersist: (next) => {
				persisted = next;
			},
		});
		let notifications = 0;
		store.subscribe(() => {
			notifications += 1;
		});

		store.pruneInstalledPlugins(new Set(["kept.plugin"]));

		expect(Object.keys(persisted)).toEqual(["kept.plugin:hud"]);
		expect(notifications).toBe(0);
	});

	it("hydrates initial active surfaces without overwriting newer pushed commits", () => {
		const store = new PluginUiStore();
		store.applySurfaceUpdate({
			kind: "upsert",
			pluginId: "oracle",
			spec: {
				surfaceId: "main",
				mode: "window",
				title: "Live Push v2",
				tree: { kind: "text", text: "fresh" },
			},
		});
		store.hydrateSurfaces([
			{
				pluginId: "oracle",
				spec: {
					surfaceId: "main",
					mode: "window",
					title: "Stale Snapshot v1",
					tree: { kind: "text", text: "stale" },
				},
			},
			{
				pluginId: "vitals",
				spec: {
					surfaceId: "hud",
					mode: "overlay",
					title: "Hydrated Vitals",
					tree: { kind: "text", text: "hp" },
				},
			},
		]);
		const byKey = new Map(store.listSurfaces().map((s) => [s.key, s]));
		expect(byKey.get("oracle:main")?.spec.title).toBe("Live Push v2");
		expect(byKey.get("vitals:hud")?.spec.title).toBe("Hydrated Vitals");
	});
});
