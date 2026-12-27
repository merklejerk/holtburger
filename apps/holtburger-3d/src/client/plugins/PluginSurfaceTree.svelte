<script lang="ts">
	import type { PluginUiNode } from "../../app/plugins/plugin-ui-contract";
	import type { MapWaypointTarget } from "../../lib/game/map/map-waypoint";
	import type { ClientSpellServices } from "../magic/spells";
	import type { UiIconRepository } from "../widgets/ui-icon-repository";
	import { providePluginRenderContext } from "./plugin-render-context";
	import PluginNodeRenderer from "./PluginNodeRenderer.svelte";

	interface Props {
		readonly node: PluginUiNode;
		readonly idPrefix: string;
		readonly visible?: boolean;
		readonly icons: UiIconRepository | null;
		readonly spells?: ClientSpellServices | null;
		readonly customIcons?: Readonly<Record<string, string>>;
		readonly onAction: (action: string, payload?: unknown) => void;
		readonly onSelectEntity?: (guid: number) => void;
		readonly onSetWaypoint?: (target: MapWaypointTarget) => void;
	}

	const props: Props = $props();

	providePluginRenderContext({
		visible: () => props.visible ?? true,
		icons: () => props.icons,
		spells: () => props.spells ?? null,
		customIcons: () => props.customIcons,
		onAction: (action, payload) => props.onAction(action, payload),
		onSelectEntity: () => props.onSelectEntity,
		onSetWaypoint: () => props.onSetWaypoint,
	});
</script>

<PluginNodeRenderer node={props.node} idPrefix={props.idPrefix} />
