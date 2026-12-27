<script lang="ts">
	import PlayIcon from "../../assets/icons/combat-play.svg?component";
	import DropdownChevron from "../../assets/icons/dropdown-chevron.svg?component";
	import DebugIcon from "../../assets/icons/hud-debug.svg?component";
	import DownloadIcon from "../../assets/icons/hud-download.svg?component";
	import EyeIcon from "../../assets/icons/hud-eye.svg?component";
	import FolderLinkIcon from "../../assets/icons/hud-folder-link.svg?component";
	import RemoveIcon from "../../assets/icons/hud-remove.svg?component";
	import ResetIcon from "../../assets/icons/hud-reset.svg?component";
	import {
		PLUGIN_STORAGE_MAX_BYTES,
		type PluginsSnapshot,
		type PluginSummary,
	} from "./plugin-manifest-contract";
	import {
		approvePluginDomains,
		dispatchPluginAction,
		formatPluginActionError,
		installPluginFromPicker,
		linkDevPluginFolderFromPicker,
		openPluginDevTools,
		reloadPlugin,
		setPluginEnabled,
		setPluginForceLoadUnsafe,
		uninstallPlugin,
	} from "./plugins-transport";
	import PopupMenu, { type PopupMenuItem } from "../ui/PopupMenu.svelte";
	import UiDialog from "../ui/UiDialog.svelte";
	import PluginIcon from "./PluginIcon.svelte";

	interface Props {
		readonly visible?: boolean;
		readonly snapshot: PluginsSnapshot | null;
		readonly surfaceVisibility?: ReadonlyMap<string, boolean>;
		readonly onToggleSurface?: (key: string) => void;
	}

	type ResolvedPrimaryTrigger =
		| {
				readonly kind: "surface";
				readonly surfaceKey: string;
				readonly tooltip: string;
				readonly visible: boolean;
		  }
		| {
				readonly kind: "action";
				readonly actionId: string;
				readonly tooltip: string;
		  };

	const {
		visible = true,
		snapshot,
		surfaceVisibility,
		onToggleSurface,
	}: Props = $props();

	let busy = $state(false);
	let errorMessage = $state<string | null>(null);
	let expandedIds = $state.raw<Readonly<Record<string, boolean>>>({});
	let approvingPluginId = $state<string | null>(null);
	let uninstallingPluginId = $state<string | null>(null);
	let deletePluginData = $state(true);
	let devMenuAnchor = $state<HTMLButtonElement | null>(null);

	$effect(() => {
		if (visible) return;
		devMenuAnchor = null;
		approvingPluginId = null;
		uninstallingPluginId = null;
	});

	const approvingPlugin = $derived(
		approvingPluginId === null
			? null
			: (snapshot?.plugins.find((p) => p.id === approvingPluginId) ?? null),
	);
	const uninstallingPlugin = $derived(
		uninstallingPluginId === null
			? null
			: (snapshot?.plugins.find((p) => p.id === uninstallingPluginId) ?? null),
	);

	function pluginDisplayName(plugin: PluginSummary): string {
		return plugin.manifest?.name ?? plugin.id;
	}

	type PluginToolAction = "link-folder" | "open-devtools";
	const devMenuItems: readonly PopupMenuItem<PluginToolAction>[] = [
		{
			action: "link-folder",
			label: "Link local folder…",
			disabled: false,
		},
		{
			action: "open-devtools",
			label: "Open Plugin DevTools",
			disabled: false,
		},
	];

	function handleDevMenuSelect(action: PluginToolAction): void {
		if (action === "link-folder") {
			void runAction(() => linkDevPluginFolderFromPicker());
		} else {
			void runAction(() => openPluginDevTools());
		}
	}

	function requestUninstall(plugin: PluginSummary): void {
		uninstallingPluginId = plugin.id;
		deletePluginData = plugin.origin.kind !== "dev-folder";
	}

	function toggleExpanded(pluginId: string): void {
		expandedIds = {
			...expandedIds,
			[pluginId]: !expandedIds[pluginId],
		};
	}

	async function runAction(action: () => Promise<unknown>): Promise<void> {
		busy = true;
		errorMessage = null;
		try {
			await action();
		} catch (error: unknown) {
			errorMessage = formatPluginActionError(error);
		} finally {
			busy = false;
		}
	}

	function formatBytes(bytes: number): string {
		if (bytes < 1024) return `${bytes} B`;
		if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
		return `${(bytes / (1024 * 1024)).toFixed(2)} MiB`;
	}

	/**
	 * Resolves the single optional primary icon trigger declared by `manifest.primary`
	 * when the plugin is actively running.
	 */
	function resolvePrimaryTrigger(
		plugin: PluginSummary,
	): ResolvedPrimaryTrigger | null {
		if (plugin.status !== "running" || plugin.manifest === null) return null;
		const primary = plugin.manifest.primary;
		if (primary === undefined) return null;
		if (primary.kind === "surface") {
			if (onToggleSurface === undefined) return null;
			const surface = plugin.surfaces.find(
				(item) => item.surfaceId === primary.surfaceId,
			);
			if (surface === undefined) return null;
			const surfaceKey = `${plugin.id}:${surface.surfaceId}`;
			const visible =
				surfaceVisibility?.get(surfaceKey) ?? surface.defaultVisible;
			const verb = visible ? "Hide" : "Show";
			const title = primary.label ?? surface.title;
			return {
				kind: "surface",
				surfaceKey,
				tooltip: `${verb} ${title}`,
				visible,
			};
		}
		const action = plugin.manifest.actions.find(
			(item) => item.id === primary.actionId,
		);
		if (action === undefined) return null;
		return {
			kind: "action",
			actionId: action.id,
			tooltip: action.label,
		};
	}
</script>

<div class="plugins-manager">
	<div class="plugins-toolbar">
		<div class="ui-split-button">
			<button
				type="button"
				class="ui-button ui-split-button-action plugin-install-action"
				title="Install a .zip or .hbplugin archive"
				disabled={busy}
				onclick={() => void runAction(() => installPluginFromPicker())}
			>
				<span class="plugin-install-icon" aria-hidden="true">
					<DownloadIcon />
				</span>
				<span>Install plugin</span>
			</button>
			<button
				type="button"
				class="ui-button ui-split-button-trigger plugin-install-menu-trigger"
				aria-label="Plugin developer tools"
				title="Developer tools"
				aria-haspopup="menu"
				aria-expanded={devMenuAnchor !== null}
				disabled={busy}
				onclick={(event) => {
					devMenuAnchor = devMenuAnchor === null ? event.currentTarget : null;
				}}
			>
				<DropdownChevron />
			</button>
		</div>
		{#if snapshot !== null}
			<div class="plugins-meta">
				<span
					title={snapshot.currentServerScope !== null
						? `Server scope: ${snapshot.currentServerScope}`
						: "Global plugin settings"}
				>
					API v{snapshot.hostPluginApi} · Live {snapshot.hostLiveApi}
				</span>
			</div>
		{/if}
	</div>

	{#if devMenuAnchor !== null}
		<PopupMenu
			anchor={devMenuAnchor}
			label="Plugin developer tools"
			items={devMenuItems}
			onclose={() => (devMenuAnchor = null)}
			onselect={handleDevMenuSelect}
		>
			{#snippet icon(item)}
				<span class="plugin-menu-icon" aria-hidden="true">
					{#if item.action === "link-folder"}
						<FolderLinkIcon />
					{:else}
						<DebugIcon />
					{/if}
				</span>
			{/snippet}
		</PopupMenu>
	{/if}

	{#if errorMessage !== null}
		<div class="plugins-error" role="alert">{errorMessage}</div>
	{/if}

	<div class="plugins-list">
		{#if snapshot === null || snapshot.plugins.length === 0}
			<p class="plugins-empty">
				No plugins installed yet. Install a <code>.zip</code> /
				<code>.hbplugin</code> archive or link a local plugin folder from the toolbar
				above.
			</p>
		{:else}
			{#each snapshot.plugins as plugin (plugin.id)}
				{@const isExpanded = Boolean(expandedIds[plugin.id])}
				{@const primary = resolvePrimaryTrigger(plugin)}
				{@const displayName = pluginDisplayName(plugin)}
				{@const enableTitle =
					snapshot.currentServerScope !== null
						? `${plugin.effectiveEnabled ? "Disable" : "Enable"} ${displayName} on ${snapshot.currentServerScope}`
						: `${plugin.effectiveEnabled ? "Disable" : "Enable"} ${displayName}`}
				{@const removeLabel =
					plugin.origin.kind === "dev-folder"
						? `Unlink ${displayName}`
						: `Remove ${displayName}`}
				<article
					class="plugin-card"
					data-expanded={isExpanded ? "true" : "false"}
				>
					<header class="plugin-row-header">
						<label class="plugin-enable-switch" title={enableTitle}>
							<input
								type="checkbox"
								aria-label={enableTitle}
								checked={plugin.effectiveEnabled}
								disabled={busy}
								onchange={(e) =>
									void runAction(() =>
										setPluginEnabled({
											pluginId: plugin.id,
											enabled: e.currentTarget.checked,
											scope:
												snapshot.currentServerScope !== null
													? "server"
													: "global",
											serverScope: snapshot.currentServerScope,
										}),
									)}
							/>
						</label>

						<button
							type="button"
							class="plugin-row-expand"
							aria-expanded={isExpanded}
							onclick={() => toggleExpanded(plugin.id)}
						>
							<span class="plugin-chevron" aria-hidden="true"
								>{isExpanded ? "▾" : "▸"}</span
							>
							<span class="plugin-card-icon">
								<PluginIcon iconDataUrl={plugin.iconDataUrl} />
							</span>
							<strong class="plugin-row-name" title={displayName}
								>{displayName}</strong
							>
						</button>

						{#if primary !== null}
							<div class="ui-icon-actions plugin-row-actions">
								{#if primary.kind === "surface"}
									<button
										type="button"
										class="ui-button ui-icon-button plugin-primary-toggle"
										aria-label={primary.tooltip}
										aria-pressed={primary.visible}
										title={primary.tooltip}
										onclick={() => onToggleSurface?.(primary.surfaceKey)}
										><EyeIcon /></button
									>
								{:else}
									<button
										type="button"
										class="ui-button ui-icon-button"
										aria-label={primary.tooltip}
										title={primary.tooltip}
										disabled={busy}
										onclick={() =>
											void runAction(() =>
												dispatchPluginAction(plugin.id, primary.actionId),
											)}><PlayIcon /></button
									>
								{/if}
							</div>
						{/if}
					</header>

					{#if plugin.pendingDomains.length > 0}
						<div class="plugin-card-banner" data-tone="warn">
							<span>
								{#if plugin.pendingDomains.includes("*")}
									Requests <strong>unrestricted outbound HTTPS access</strong> (any
									public website)
								{:else}
									Requests outbound HTTPS access to:
									<strong>{plugin.pendingDomains.join(", ")}</strong>
								{/if}
							</span>
							<button
								type="button"
								class="ui-button"
								disabled={busy}
								onclick={() => (approvingPluginId = plugin.id)}
								>Review & Approve…</button
							>
						</div>
					{/if}

					{#if plugin.compatibility.kind === "incompatible"}
						<div class="plugin-card-banner" data-tone="error">
							<span>{plugin.compatibility.reason}</span>
							<label class="ui-checkbox plugin-inline-checkbox">
								<input
									type="checkbox"
									checked={plugin.forceLoadUnsafe}
									disabled={busy}
									onchange={(e) =>
										void runAction(() =>
											setPluginForceLoadUnsafe(
												plugin.id,
												e.currentTarget.checked,
											),
										)}
								/>
								<span>Force load (unsafe)</span>
							</label>
						</div>
					{/if}

					{#if plugin.lastError !== null && plugin.compatibility.kind === "compatible"}
						<div class="plugin-card-banner" data-tone="error">
							<span>{plugin.lastError}</span>
						</div>
					{/if}

					{#if isExpanded}
						<div class="plugin-card-body">
							<div class="plugin-detail-header">
								<div class="plugin-detail-meta">
									{#if plugin.manifest !== null}
										<span class="plugin-card-version"
											>v{plugin.manifest.version}</span
										>
										{#if plugin.manifest.author}
											<span class="plugin-card-version"
												>by {plugin.manifest.author}</span
											>
										{/if}
									{:else}
										<span class="plugin-card-version"
											>Invalid manifest.json</span
										>
									{/if}
								</div>
								<div class="ui-icon-actions">
									<button
										type="button"
										class="ui-button ui-icon-button"
										aria-label={`Reload ${displayName}`}
										title={`Reload ${displayName}`}
										disabled={busy}
										onclick={() =>
											void runAction(() => reloadPlugin(plugin.id))}
										><ResetIcon /></button
									>
									<button
										type="button"
										class="ui-button ui-icon-button"
										aria-label={removeLabel}
										title={removeLabel}
										disabled={busy}
										onclick={() => requestUninstall(plugin)}
										><RemoveIcon /></button
									>
								</div>
							</div>

							{#if plugin.manifest?.description}
								<p class="plugin-card-desc">{plugin.manifest.description}</p>
							{/if}

							<details class="ui-disclosure plugin-diagnostics-disclosure">
								<summary>
									Diagnostics
									{#if plugin.diagnostics.schemaDriftWarning !== null}
										<span class="plugin-pill" data-tone="warn"
											>Schema Drift</span
										>
									{/if}
								</summary>
								<div class="plugin-diagnostics">
									<div class="plugin-diag-grid">
										<span>ID: <code>{plugin.id}</code></span>
										<span>Reloads: {plugin.diagnostics.reloadCount}</span>
										<span>
											Storage: {formatBytes(plugin.diagnostics.storageBytes)} / {formatBytes(
												PLUGIN_STORAGE_MAX_BYTES,
											)}
										</span>
										{#if snapshot.currentServerScope !== null}
											<span
												>Scope: <code>{snapshot.currentServerScope}</code></span
											>
										{/if}
										{#if plugin.diagnostics.lastUiCommitBytes !== null}
											<span>
												Last UI commit: {formatBytes(
													plugin.diagnostics.lastUiCommitBytes,
												)}
											</span>
										{/if}
										{#if plugin.diagnostics.lastChatFilterMs !== null}
											<span>
												Last chat filter: {plugin.diagnostics.lastChatFilterMs} ms
												{plugin.diagnostics.chatFilterTripped
													? " (tripped)"
													: ""}
											</span>
										{/if}
									</div>
									{#if plugin.origin.kind === "dev-folder"}
										<div class="plugin-diag-path">
											Folder: <code>{plugin.origin.path}</code>
										</div>
									{/if}
									{#if plugin.diagnostics.schemaDriftWarning !== null}
										<div class="plugin-card-banner" data-tone="warn">
											<span>{plugin.diagnostics.schemaDriftWarning}</span>
										</div>
									{/if}
									{#if plugin.diagnostics.recentLogs.length > 0}
										<div class="plugin-diag-logs">
											{#each plugin.diagnostics.recentLogs.slice(-20) as entry, idx (`${entry.timestampMs}-${idx}`)}
												<div class="plugin-log-line" data-level={entry.level}>
													[{entry.level}] {entry.message}
												</div>
											{/each}
										</div>
									{/if}
								</div>
							</details>
						</div>
					{/if}
				</article>
			{/each}
		{/if}
	</div>
</div>

{#if approvingPlugin !== null}
	{@const requestsAnyHost = approvingPlugin.pendingDomains.includes("*")}
	{@const approvingName = pluginDisplayName(approvingPlugin)}
	<UiDialog
		title="Approve Internet Access"
		className="plugin-network-approval-dialog"
		onCancel={() => (approvingPluginId = null)}
	>
		<p>
			{#if requestsAnyHost}
				<strong>{approvingName}</strong> requests
				<strong>unrestricted outbound HTTPS access</strong> to any public website:
			{:else}
				<strong>{approvingName}</strong> requests outbound HTTPS access to the
				following domain{approvingPlugin.pendingDomains.length === 1
					? ""
					: "s"}:
			{/if}
		</p>
		<ul class="plugin-domain-list">
			{#each approvingPlugin.pendingDomains as domain (domain)}
				{#if domain === "*"}
					<li class="plugin-wildcard-domain">
						<strong>Any public HTTPS website</strong> (<code>*</code>)
					</li>
				{:else}
					<li><code>https://{domain}</code></li>
				{/if}
			{/each}
		</ul>
		{#if requestsAnyHost}
			<p class="plugin-wildcard-warning">
				This allows the plugin to send in-game data to any public HTTPS server
				(localhost and private network hosts remain blocked). Only approve if
				you trust this plugin.
			</p>
		{/if}
		<p class="plugin-sandbox-note">
			Plugins run inside an OS sandbox with zero access to your filesystem or
			computer. Only approve domains you recognize and trust.
		</p>
		<div class="ui-dialog-actions">
			<button
				type="button"
				class="ui-button"
				onclick={() => (approvingPluginId = null)}>Cancel</button
			>
			<button
				type="button"
				class="ui-button"
				disabled={busy}
				onclick={() => {
					const target = approvingPlugin;
					if (target === null) return;
					approvingPluginId = null;
					void runAction(() =>
						approvePluginDomains(target.id, target.pendingDomains),
					);
				}}
				>{requestsAnyHost
					? "Approve Unrestricted Access"
					: "Approve Domains"}</button
			>
		</div>
	</UiDialog>
{/if}

{#if uninstallingPlugin !== null}
	{@const isLinked = uninstallingPlugin.origin.kind === "dev-folder"}
	{@const uninstallingName = pluginDisplayName(uninstallingPlugin)}
	<UiDialog
		title={isLinked ? "Unlink Plugin" : "Remove Plugin"}
		className="plugin-uninstall-dialog"
		onCancel={() => (uninstallingPluginId = null)}
	>
		<p>
			{#if isLinked}
				Unlink <strong>{uninstallingName}</strong>? Your local folder on disk
				will not be deleted.
			{:else}
				Remove <strong>{uninstallingName}</strong> and its installed files?
			{/if}
		</p>
		<label class="ui-checkbox plugin-uninstall-data-toggle">
			<input type="checkbox" bind:checked={deletePluginData} />
			<span>
				Also delete saved plugin data
				{#if uninstallingPlugin.diagnostics.storageBytes > 0}
					({formatBytes(uninstallingPlugin.diagnostics.storageBytes)})
				{/if}
			</span>
		</label>
		<div class="ui-dialog-actions">
			<button
				type="button"
				class="ui-button"
				onclick={() => (uninstallingPluginId = null)}>Cancel</button
			>
			<button
				type="button"
				class="ui-button"
				disabled={busy}
				onclick={() => {
					const target = uninstallingPlugin;
					const shouldDeleteData = deletePluginData;
					if (target === null) return;
					uninstallingPluginId = null;
					void runAction(() =>
						uninstallPlugin(target.id, { deleteData: shouldDeleteData }),
					);
				}}>{isLinked ? "Unlink" : "Remove"}</button
			>
		</div>
	</UiDialog>
{/if}

<style>
	@layer components {
		.plugins-manager {
			display: flex;
			flex-direction: column;
			gap: 8px;
			min-height: 0;
			flex: 1 1 auto;
		}
		.plugins-toolbar {
			display: flex;
			align-items: center;
			justify-content: space-between;
			gap: 8px;
		}
		.plugin-install-action {
			display: inline-flex;
			align-items: center;
			gap: 6px;
		}
		.plugin-install-icon,
		.plugin-menu-icon {
			display: inline-flex;
			align-items: center;
			justify-content: center;
			width: 1em;
			height: 1em;
			flex: none;
		}
		.plugin-install-icon :global(svg),
		.plugin-menu-icon :global(svg) {
			width: 100%;
			height: 100%;
		}
		.plugin-install-menu-trigger {
			inline-size: 1.4rem;
		}
		.plugins-meta {
			color: var(--ui-color-muted);
			font-size: calc(var(--ui-font-size-micro) * var(--ui-text-scale));
			white-space: nowrap;
		}
		.plugins-error {
			padding: 6px 10px;
			border-radius: 4px;
			border: 1px solid var(--ui-color-danger);
			color: var(--ui-color-danger);
			overflow-wrap: anywhere;
		}
		.plugins-list {
			display: flex;
			flex-direction: column;
			gap: 6px;
			overflow: auto;
			min-height: 0;
			flex: 1 1 auto;
		}
		.plugins-empty {
			margin: 12px 0;
			color: var(--ui-color-muted);
		}
		.plugin-card {
			display: flex;
			flex-direction: column;
			gap: 6px;
			padding: 5px 8px;
			border-radius: 5px;
			border: 1px solid
				color-mix(in srgb, var(--ui-color-border) 65%, transparent);
			background: color-mix(in srgb, var(--ui-color-surface) 80%, transparent);
		}
		.plugin-card[data-expanded="true"] {
			border-color: color-mix(in srgb, var(--ui-color-border) 90%, transparent);
		}
		.plugin-row-header {
			display: flex;
			align-items: center;
			gap: 8px;
			min-width: 0;
			min-height: var(--ui-icon-action-size);
		}
		.plugin-enable-switch {
			display: inline-flex;
			align-items: center;
			flex: none;
			cursor: pointer;
		}
		.plugin-row-expand {
			display: flex;
			align-items: center;
			gap: 6px;
			flex: 1 1 auto;
			min-width: 0;
			padding: 2px 0;
			border: 0;
			background: transparent;
			color: inherit;
			font: inherit;
			text-align: left;
			cursor: pointer;
		}
		.plugin-row-expand:hover .plugin-row-name {
			color: var(--ui-color-highlight);
		}
		.plugin-chevron {
			width: 0.9em;
			flex: none;
			color: var(--ui-color-muted);
			text-align: center;
		}
		.plugin-row-name {
			min-width: 0;
			overflow: hidden;
			text-overflow: ellipsis;
			white-space: nowrap;
		}
		.plugin-row-actions {
			flex: none;
		}
		.plugin-primary-toggle[aria-pressed="true"] {
			border-color: var(--ui-color-accent);
			color: var(--ui-color-accent);
		}
		.plugin-card-icon {
			display: inline-flex;
			align-items: center;
			justify-content: center;
			width: 1.15em;
			height: 1.15em;
			color: var(--ui-color-accent);
			flex: none;
		}
		.plugin-card-icon :global(svg) {
			width: 100%;
			height: 100%;
		}
		.plugin-inline-checkbox {
			cursor: pointer;
		}
		.plugin-card-body {
			display: flex;
			flex-direction: column;
			gap: 8px;
			padding-top: 6px;
			border-top: 1px solid
				color-mix(in srgb, var(--ui-color-border) 45%, transparent);
		}
		.plugin-detail-header {
			display: flex;
			align-items: center;
			justify-content: space-between;
			gap: 8px;
		}
		.plugin-detail-meta {
			display: flex;
			flex-wrap: wrap;
			align-items: center;
			gap: 6px;
			min-width: 0;
		}
		.plugin-card-version {
			color: var(--ui-color-muted);
			font-size: calc(var(--ui-font-size-micro) * var(--ui-text-scale));
		}
		.plugin-card-desc {
			margin: 0;
			color: var(--ui-color-muted);
			font-size: calc(var(--ui-font-size-micro) * var(--ui-text-scale));
		}
		.plugin-pill {
			padding: 1px 7px;
			border-radius: 999px;
			font-size: calc(var(--ui-font-size-micro) * var(--ui-text-scale));
			border: 1px solid
				color-mix(in srgb, var(--ui-color-border) 70%, transparent);
			white-space: nowrap;
		}
		.plugin-pill[data-tone="warn"] {
			color: var(--ui-color-warning);
			border-color: var(--ui-color-warning);
		}
		.plugin-card-banner {
			display: flex;
			flex-wrap: wrap;
			justify-content: space-between;
			align-items: center;
			gap: 8px;
			padding: 5px 8px;
			border-radius: 4px;
			font-size: calc(var(--ui-font-size-micro) * var(--ui-text-scale));
			border: 1px solid var(--ui-color-border);
			overflow-wrap: anywhere;
		}
		.plugin-card-banner[data-tone="warn"] {
			border-color: var(--ui-color-warning);
			color: var(--ui-color-warning);
		}
		.plugin-card-banner[data-tone="error"] {
			border-color: var(--ui-color-danger);
			color: var(--ui-color-danger);
		}
		.plugin-diagnostics-disclosure {
			border-top-color: color-mix(
				in srgb,
				var(--ui-color-border) 35%,
				transparent
			);
		}
		.plugin-diagnostics-disclosure > summary {
			padding: 6px 0 2px;
			font-size: calc(var(--ui-font-size-micro) * var(--ui-text-scale));
			color: var(--ui-color-muted);
		}
		.plugin-diagnostics-disclosure > summary .plugin-pill {
			margin-left: 6px;
		}
		.plugin-diagnostics {
			display: flex;
			flex-direction: column;
			gap: 6px;
			padding-top: 6px;
			font-size: calc(var(--ui-font-size-micro) * var(--ui-text-scale));
		}
		.plugin-diag-grid {
			display: flex;
			flex-wrap: wrap;
			gap: 10px;
			color: var(--ui-color-muted);
		}
		.plugin-diag-path {
			color: var(--ui-color-muted);
			overflow-wrap: anywhere;
		}
		.plugin-diag-logs {
			max-height: 140px;
			overflow: auto;
			padding: 6px 8px;
			border-radius: 4px;
			background: color-mix(in srgb, var(--ui-color-shadow) 45%, transparent);
			font-family: var(--ui-font-mono, monospace);
		}
		.plugin-log-line[data-level="warn"] {
			color: var(--ui-color-warning);
		}
		.plugin-log-line[data-level="error"] {
			color: var(--ui-color-danger);
		}
		.plugin-domain-list {
			margin: 8px 0;
			padding-left: 1.25em;
		}
		.plugin-wildcard-domain,
		.plugin-wildcard-warning {
			color: var(--ui-color-warning);
		}
		.plugin-wildcard-warning {
			margin: 0 0 8px;
			font-size: calc(var(--ui-font-size-micro) * var(--ui-text-scale));
		}
		.plugin-sandbox-note {
			color: var(--ui-color-muted);
			font-size: calc(var(--ui-font-size-micro) * var(--ui-text-scale));
		}
		.plugin-uninstall-data-toggle {
			margin: 10px 0 4px;
			cursor: pointer;
		}
	}
</style>
