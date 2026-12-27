<script lang="ts">
	import { onMount } from "svelte";
	import { submitPregameOnEnter } from "../client/pregame/pregame-submit";
	import PregameScreen from "../app/desktop/PregameScreen.svelte";
	import UiDialog from "../app/ui/UiDialog.svelte";
	import UiTabPanel from "../app/ui/UiTabPanel.svelte";
	import UiTabs from "../app/ui/UiTabs.svelte";
	import { navigateVerticalButtons } from "../app/ui/vertical-button-navigation";
	import EditIcon from "../assets/icons/hud-edit.svg?component";
	import DeleteIcon from "../assets/icons/character-delete.svg?component";
	import SelectionMarker from "../assets/icons/pregame-selection.svg?component";
	import EyeIcon from "../assets/icons/hud-eye.svg?component";
	import SettingsIcon from "../assets/icons/hud-settings.svg?component";
	import PluginsIcon from "../assets/icons/hud-plugins.svg?component";
	import AppSettingsDialog from "./AppSettingsDialog.svelte";
	import LauncherPluginsDialog from "./LauncherPluginsDialog.svelte";
	import ExplorerLauncherView from "./ExplorerLauncherView.svelte";
	import ServerDirectoryDialog from "./ServerDirectoryDialog.svelte";
	import { provideAppInputPolicy } from "../lib/input/app-input-policy-context";
	import { requestElectronClientClose } from "../lib/host/electron-host-transport";
	import { launcherTransport } from "./launcher-transport";
	import type {
		ExplorerLaunchRequest,
		LauncherSnapshot,
		LauncherServer,
		LauncherProfileView,
		LauncherCredentials,
		LauncherViewMode,
	} from "./launcher-contract";
	import {
		formatOverlayBytes,
		type OverlayCacheStats,
		type OverlayLaunchMode,
		type OverlaySyncProgress,
		type ServerAssetOverlay,
		type ServerOverlayProbeMap,
	} from "../app/desktop/asset-overlay-contract";

	const transport = launcherTransport();
	const { keyboard } = provideAppInputPolicy();
	let snapshot = $state<LauncherSnapshot | null>(null);
	let failure = $state<string | null>(null);
	/** Capture the selected diagnostic so refreshes cannot replace text being read. */
	let errorDetails = $state<string | null>(null);
	/** Native diagnostics survive refresh; dismissal belongs only to this launcher document. */
	let dismissedSnapshotFailure = $state<string | null>(null);
	const notice = $derived(
		failure ??
			(snapshot?.failure === dismissedSnapshotFailure
				? null
				: snapshot?.failure) ??
			null,
	);
	const LAUNCHER_MODE_TABS = [
		{
			value: "client" as const,
			label: "Client",
			id: "launcher-client-tab",
			panelId: "launcher-client-panel",
		},
		{
			value: "explorer" as const,
			label: "Explorer",
			id: "launcher-explorer-tab",
			panelId: "launcher-explorer-panel",
		},
	] as const;

	let busy = $state(false);
	let viewMode = $state<LauncherViewMode>("client");
	let explorerDefaults = $state<ExplorerLaunchRequest | null>(null);
	/** Primary submit control keeps keyboard entry on the validated form path. */
	let playButton = $state<HTMLButtonElement>();
	let browsingServers = $state(false);
	/** App startup preferences remain independent of server/profile drafts. */
	let editingAppSettings = $state(false);
	let managingPlugins = $state(false);
	let selectedServerId = $state("");
	let selectedProfileId = $state("");
	let account = $state("");
	let password = $state("");
	/** Baseline for the selected preset; null also allows repairing missing or unreadable credentials. */
	let savedProfileCredentials = $state<LauncherCredentials | null>(null);
	/** Revealing a password is local to the current credential draft. */
	let passwordVisible = $state(false);
	const server = $derived(
		snapshot?.servers.find((value) => value.id === selectedServerId) ?? null,
	);
	const profiles = $derived(
		snapshot?.profiles.filter((value) => value.serverId === selectedServerId) ??
			[],
	);
	const profile = $derived(
		profiles.find((value) => value.id === selectedProfileId) ?? null,
	);
	const profileChanged = $derived(
		profile !== null &&
			(savedProfileCredentials === null ||
				account !== savedProfileCredentials.account ||
				password !== savedProfileCredentials.password),
	);
	type Editor =
		| {
				kind: "server";
				/** Creating selects the new server; metadata edits preserve the current selection. */
				mode: "add" | "edit";
				id: string;
				name: string;
				host: string;
				port: number;
				/** Empty inherits the application default; edits persist only on Save. */
				contentPath: string;
				overlayMode: ServerAssetOverlay["mode"];
				overlayManifestUrl: string;
		  }
		| { kind: "delete-server"; value: LauncherServer }
		| { kind: "delete-profile"; value: LauncherProfileView }
		| { kind: "new-profile"; name: string };
	let editor = $state<Editor | null>(null);
	/** Per-server cached overlay stats loaded for the active Edit Server dialog. */
	let serverOverlayCache = $state<OverlayCacheStats | null>(null);
	let overlayProbes = $state<ServerOverlayProbeMap>({});
	type OverlaySyncDialog =
		| { readonly kind: "progress"; readonly progress: OverlaySyncProgress }
		| {
				readonly kind: "failed";
				readonly serverName: string;
				readonly message: string;
				readonly canUseCached: boolean;
		  };
	let overlaySync = $state<OverlaySyncDialog | null>(null);
	const selectedOverlayStatus = $derived(
		server === null ? null : (overlayProbes[server.id] ?? null),
	);

	function diagnostic(error: unknown): string {
		return error instanceof Error ? error.message : String(error);
	}
	async function refresh(): Promise<void> {
		snapshot = await transport.snapshot();
	}
	async function chooseProfile(id: string): Promise<void> {
		savedProfileCredentials = null;
		passwordVisible = false;
		selectedProfileId = id;
		account = "";
		password = "";
		const serverId = selectedServerId;
		if (serverId !== "") {
			const saved = await transport.credentials({
				serverId,
				profileId: id === "" ? null : id,
			});
			if (
				selectedServerId === serverId &&
				selectedProfileId === id &&
				saved !== null
			) {
				account = saved.account;
				password = saved.password;
				if (id !== "") savedProfileCredentials = saved;
			}
		}
	}
	function chooseServer(id: string): void {
		// Server buttons retain focus while credentials load; block activation without disabling the DOM control.
		if (busy) return;
		selectedServerId = id;
		void run(async () => {
			await chooseProfile(snapshot?.lastProfileByServer[id] ?? "");
		});
	}
	/** The focused server owns arrow navigation; row actions keep their native button behavior. */
	function navigateServers(event: KeyboardEvent): void {
		if (busy || !(event.target instanceof HTMLButtonElement)) return;
		const buttons = event.target
			.closest(".launcher-rows")
			?.querySelectorAll<HTMLButtonElement>(".launcher-server-choice");
		if (buttons !== undefined) navigateVerticalButtons(event, buttons)?.click();
	}
	async function run(action: () => Promise<void>): Promise<void> {
		if (busy) return;
		busy = true;
		failure = null;
		try {
			await action();
		} catch (error) {
			failure = diagnostic(error);
		} finally {
			busy = false;
		}
	}
	function dismissFailure(): void {
		failure = null;
		dismissedSnapshotFailure = snapshot?.failure ?? null;
	}
	function openEditServer(item: LauncherServer): void {
		serverOverlayCache = null;
		editor = {
			kind: "server",
			mode: "edit",
			id: item.id,
			name: item.name,
			contentPath: item.contentPath ?? "",
			overlayMode: item.assetOverlay.mode,
			overlayManifestUrl:
				item.assetOverlay.mode === "custom"
					? item.assetOverlay.manifestUrl
					: "",
			...item.endpoint,
		};
		const targetId = item.id;
		void transport
			.overlayCacheStats(targetId)
			.then((stats) => {
				if (
					editor?.kind === "server" &&
					editor.mode === "edit" &&
					editor.id === targetId
				) {
					serverOverlayCache = stats;
				}
			})
			.catch((error) => {
				if (
					editor?.kind === "server" &&
					editor.mode === "edit" &&
					editor.id === targetId
				) {
					failure = diagnostic(error);
				}
			});
	}
	async function clearServerOverlayCache(): Promise<void> {
		const draft = editor;
		if (draft?.kind !== "server" || draft.mode !== "edit") return;
		const targetId = draft.id;
		await run(async () => {
			const stats = await transport.clearOverlayCache(targetId);
			if (
				editor?.kind === "server" &&
				editor.mode === "edit" &&
				editor.id === targetId
			) {
				serverOverlayCache = stats;
			}
		});
	}
	async function saveEditor(): Promise<void> {
		const value = editor;
		if (!value) return;
		await run(async () => {
			const previousServerId = selectedServerId;
			const previousProfileId = selectedProfileId;
			switch (value.kind) {
				case "new-profile":
					await persistProfile(crypto.randomUUID(), value.name);
					editor = null;
					return;
				case "server":
					if (value.port === undefined) throw new Error("Enter a server port.");
					await transport.saveServer({
						id: value.id,
						name: value.name,
						endpoint: { host: value.host, port: value.port },
						contentPath: value.contentPath === "" ? null : value.contentPath,
						assetOverlay:
							value.overlayMode === "custom"
								? { mode: "custom", manifestUrl: value.overlayManifestUrl }
								: { mode: value.overlayMode },
					});
					if (value.mode === "add") {
						selectedServerId = value.id;
						selectedProfileId = "";
					}
					break;
				case "delete-server":
					await transport.deleteServer(value.value.id);
					if (selectedServerId === value.value.id) {
						selectedServerId = "";
						selectedProfileId = "";
					}
					break;
				case "delete-profile":
					await transport.deleteProfile(value.value.id);
					selectedProfileId = "";
					break;
			}
			editor = null;
			await refresh();
			if (
				selectedServerId !== previousServerId ||
				selectedProfileId !== previousProfileId
			)
				await chooseProfile(selectedProfileId);
		});
	}
	async function persistProfile(id: string, name: string): Promise<void> {
		if (server === null) return;
		const serverId = server.id;
		await transport.saveProfile({
			id,
			serverId,
			name,
			credentials: { account, password },
		});
		await refresh();
		await chooseProfile(id);
	}
	async function play(overlayMode: OverlayLaunchMode = "sync"): Promise<void> {
		if (server === null || busy || snapshot?.canPlay !== true || !account)
			return;
		const targetServer = server;
		overlaySync = null;
		await run(async () => {
			try {
				const prepared = await transport.prepareOverlays({
					serverId: targetServer.id,
					mode: overlayMode,
				});
				if (prepared.kind === "cancelled") {
					overlaySync = null;
					return;
				}
				if (prepared.kind === "failed") {
					overlaySync = {
						kind: "failed",
						serverName: targetServer.name,
						message: prepared.message,
						canUseCached: prepared.canUseCached,
					};
					return;
				}
				overlaySync = null;
				await transport.play({
					serverId: targetServer.id,
					profileId: profile?.id ?? null,
					credentials: { account, password },
				});
				password = "";
			} finally {
				if (overlaySync?.kind === "progress") overlaySync = null;
			}
		});
	}
	async function launchExplorer(request: ExplorerLaunchRequest): Promise<void> {
		if (busy || snapshot?.canPlay !== true) return;
		await run(async () => {
			await transport.launchExplorer(request);
		});
	}
	async function browseExplorerContent(
		previous: string | null,
	): Promise<string | null> {
		let selected: string | null = null;
		await run(async () => {
			selected = await transport.chooseContentPath(previous);
		});
		return selected;
	}
	async function browseExplorerWeenieCatalog(
		previous: string | null,
	): Promise<string | null> {
		let selected: string | null = null;
		await run(async () => {
			selected = await transport.chooseWeenieCatalog(previous);
		});
		return selected;
	}
	onMount(() => {
		const unmount = keyboard.mount(document);
		const stopProbes = transport.listenOverlayProbes((statuses) => {
			overlayProbes = statuses;
		});
		const stopProgress = transport.listenOverlayProgress((progress) => {
			// Avoid flashing a modal during quick checking; show progress once downloading or converting.
			if (progress.phase !== "checking") {
				overlaySync = { kind: "progress", progress };
			}
		});
		void run(async () => {
			await refresh();
			try {
				overlayProbes = await transport.overlayProbes();
			} catch {
				// Non-fatal: background updates arrive via listenOverlayProbes.
			}
			if (snapshot?.initialView === "explorer") viewMode = "explorer";
			try {
				explorerDefaults = await transport.explorerSettings();
			} catch (error) {
				failure = diagnostic(error);
			}
			selectedServerId =
				snapshot?.lastSelection?.serverId ?? snapshot?.servers[0]?.id ?? "";
			await chooseProfile(
				snapshot?.lastProfileByServer[selectedServerId] ?? "",
			);
		});
		return () => {
			stopProbes();
			stopProgress();
			unmount();
		};
	});
</script>

{#snippet errorNotice()}
	<div class="launcher-error ui-panel" role="alert">
		<p class="launcher-error-message">{notice}</p>
		<div class="ui-icon-actions">
			<button
				class="ui-button ui-icon-button pregame-quiet launcher-error-inspect"
				type="button"
				aria-label="View full error"
				title="View full error"
				onclick={() => (errorDetails = notice)}
				><span class="pregame-icon" aria-hidden="true"><EyeIcon /></span
				></button
			>
			<button
				class="ui-button ui-icon-button pregame-quiet"
				type="button"
				aria-label="Dismiss error"
				title="Dismiss error"
				onclick={dismissFailure}>×</button
			>
		</div>
	</div>
{/snippet}

{#snippet modeSwitcher()}
	<div class="launcher-mode-tabs">
		<UiTabs
			label="Launcher mode"
			tabs={LAUNCHER_MODE_TABS.map((tab) => ({ ...tab, disabled: busy }))}
			selected={viewMode}
			onSelect={(value) => {
				if (!busy) viewMode = value;
			}}
		/>
	</div>
{/snippet}

<PregameScreen
	branding="corner"
	showPortalLogo={true}
	backdrop={false}
	onDefaultKeydown={(event) => {
		if (
			viewMode === "client" &&
			editor === null &&
			!browsingServers &&
			!editingAppSettings &&
			!managingPlugins &&
			errorDetails === null
		)
			submitPregameOnEnter(
				event,
				playButton,
				event.target instanceof HTMLButtonElement &&
					event.target.classList.contains("launcher-server-choice"),
			);
	}}
	headerCenter={notice !== null ? errorNotice : undefined}
	headerAside={modeSwitcher}
>
	<UiTabPanel
		id="launcher-explorer-panel"
		labelledBy="launcher-explorer-tab"
		active={viewMode === "explorer"}
		scroll={true}
	>
		<div class="launcher-explorer-panel">
			<ExplorerLauncherView
				{busy}
				canPlay={snapshot?.canPlay === true}
				initialDefaults={explorerDefaults}
				onBrowseContent={browseExplorerContent}
				onBrowseWeenieCatalog={browseExplorerWeenieCatalog}
				onLaunch={launchExplorer}
			/>
		</div>
	</UiTabPanel>
	<UiTabPanel
		id="launcher-client-panel"
		labelledBy="launcher-client-tab"
		active={viewMode === "client"}
		scroll={false}
	>
		<section class="launcher" aria-busy={busy}>
			{#if !snapshot}{@render heading()}{/if}
			{#if snapshot}
				<div class="launcher-columns">
					<section class="launcher-list" aria-label="Servers">
						{@render heading()}
						<h2>Servers</h2>
						<div
							class="launcher-rows"
							use:keyboard.scope={{
								nativeControls: true,
								keydown: navigateServers,
							}}
						>
							{#each snapshot.servers as item, index (item.id)}
								{@const selected = selectedServerId === item.id}
								<div class="launcher-server-row" data-selected={selected}>
									<button
										class="ui-button pregame-quiet launcher-server-choice"
										type="button"
										aria-pressed={selected}
										aria-disabled={busy}
										tabindex={selected ||
										(selectedServerId === "" && index === 0)
											? 0
											: -1}
										onclick={() => chooseServer(item.id)}
									>
										<span class="launcher-selection-marker" aria-hidden="true"
											><SelectionMarker /></span
										>
										<span class="launcher-server-label"
											><strong>{item.name}</strong><small
												>{item.endpoint.host}:{item.endpoint.port}</small
											></span
										>
									</button>
									<div class="ui-icon-actions launcher-server-actions">
										<button
											class="ui-button ui-icon-button pregame-quiet"
											type="button"
											disabled={busy}
											aria-label={`Edit ${item.name}`}
											title={`Edit ${item.name}`}
											onclick={() => openEditServer(item)}
											><span class="pregame-icon" aria-hidden="true"
												><EditIcon /></span
											></button
										>
										<button
											class="ui-button ui-icon-button pregame-quiet"
											type="button"
											disabled={busy}
											aria-label={`Delete ${item.name}`}
											title={`Delete ${item.name}`}
											onclick={() =>
												(editor = { kind: "delete-server", value: item })}
											><span class="pregame-icon" aria-hidden="true"
												><DeleteIcon /></span
											></button
										>
									</div>
								</div>
							{:else}<p>Add a server to get started.</p>{/each}
						</div>
						<div class="launcher-actions">
							<button
								class="pregame-action ui-button"
								disabled={busy}
								onclick={() =>
									(editor = {
										kind: "server",
										mode: "add",
										id: crypto.randomUUID(),
										name: "",
										host: "",
										port: 9000,
										contentPath: "",
										overlayMode: "auto",
										overlayManifestUrl: "",
									})}>Add server</button
							>
							<button
								class="pregame-action ui-button"
								disabled={busy}
								onclick={() => (browsingServers = true)}
								>Import from TreeStats</button
							>
						</div>
					</section>
					<form
						class="launcher-profile"
						aria-label="Launch options"
						onsubmit={(event) => {
							event.preventDefault();
							void play();
						}}
					>
						<header>
							<h2>Launch options</h2>
						</header>
						<div class="launcher-profile-picker">
							<label
								>Profile (optional)<select
									class="ui-input"
									value={selectedProfileId}
									disabled={busy || !server}
									onchange={(event) =>
										void run(() => chooseProfile(event.currentTarget.value))}
								>
									<option value="">No profile</option>
									{#each profiles as item (item.id)}<option value={item.id}
											>{item.name}</option
										>{/each}
								</select></label
							>
							{#if profile}
								<div class="ui-icon-actions">
									<button
										class="ui-button ui-icon-button pregame-quiet"
										type="button"
										aria-label="Delete profile"
										title="Delete profile"
										disabled={busy}
										onclick={() => {
											if (profile)
												editor = { kind: "delete-profile", value: profile };
										}}
										><span class="pregame-icon" aria-hidden="true"
											><DeleteIcon /></span
										></button
									>
								</div>
							{/if}
						</div>
						{#if profile?.credentialStatus === "unavailable"}<p role="alert">
								Saved credentials could not be loaded. Enter credentials and
								overwrite this profile to repair it.
							</p>{/if}
						<label
							>Account<input
								class="ui-input"
								autocomplete="username"
								required
								bind:value={account}
								disabled={busy || !server}
							/></label
						>
						<div class="launcher-password">
							<label
								>Password<input
									class="ui-input"
									type={passwordVisible ? "text" : "password"}
									autocomplete="current-password"
									bind:value={password}
									disabled={busy || !server}
								/></label
							>
							<div class="ui-icon-actions">
								<button
									class="ui-button ui-icon-button pregame-quiet"
									type="button"
									aria-label={passwordVisible
										? "Hide password"
										: "Show password"}
									title={passwordVisible ? "Hide password" : "Show password"}
									aria-pressed={passwordVisible}
									disabled={busy || !server}
									onclick={() => (passwordVisible = !passwordVisible)}
									><span class="pregame-icon" aria-hidden="true"
										><EyeIcon /></span
									></button
								>
							</div>
						</div>

						<div class="launcher-actions">
							{#if profile}<button
									class="pregame-action ui-button"
									type="button"
									disabled={busy || !account || !profileChanged}
									onclick={() => {
										if (profile && profileChanged)
											void run(() => persistProfile(profile.id, profile.name));
									}}>Overwrite profile</button
								>{/if}
							<button
								class="pregame-action ui-button launcher-save-profile"
								type="button"
								disabled={busy || !server || !account}
								onclick={() =>
									(editor = { kind: "new-profile", name: account })}
								>Save to new profile</button
							>
						</div>
						{#if selectedOverlayStatus?.kind === "ready"}
							<p class="launcher-overlay-status" role="status">
								{#if selectedOverlayStatus.pendingDownloadBytes > 0}
									Custom assets available ({formatOverlayBytes(
										selectedOverlayStatus.pendingDownloadBytes,
									)} download)
								{:else}
									Custom assets ready ({selectedOverlayStatus.packCount}
									{selectedOverlayStatus.packCount === 1 ? "pack" : "packs"})
								{/if}
							</p>
						{:else if selectedOverlayStatus?.kind === "error"}
							<p
								class="launcher-overlay-status launcher-overlay-status-error"
								role="status"
							>
								Custom assets unavailable: {selectedOverlayStatus.message}
							</p>
						{/if}
						<button
							bind:this={playButton}
							class="pregame-primary pregame-action ui-button launcher-play"
							type="submit"
							disabled={busy || !snapshot.canPlay || !server || !account}
							>Play</button
						>
					</form>
				</div>
			{:else}<p>Loading launcher settings…</p>{/if}
		</section>
	</UiTabPanel>
	{#snippet footer()}
		<button
			class="pregame-action ui-button pregame-quiet"
			onclick={() =>
				void requestElectronClientClose().catch(
					(error) => (failure = diagnostic(error)),
				)}>Quit application</button
		>
	{/snippet}
	{#snippet footerAside()}
		<button
			class="ui-button ui-icon-button pregame-quiet"
			type="button"
			aria-label="Plugins"
			title="Plugins"
			disabled={busy}
			onclick={() => (managingPlugins = true)}
			><span class="pregame-icon launcher-settings-icon" aria-hidden="true"
				><PluginsIcon /></span
			></button
		>
		<button
			class="ui-button ui-icon-button pregame-quiet"
			type="button"
			aria-label="App settings"
			title="App settings"
			disabled={busy}
			onclick={() => (editingAppSettings = true)}
			><span class="pregame-icon launcher-settings-icon" aria-hidden="true"
				><SettingsIcon /></span
			></button
		>
	{/snippet}
	{#if errorDetails !== null}
		<UiDialog
			title="Error details"
			className="launcher-error-dialog"
			onCancel={() => (errorDetails = null)}
		>
			<div class="launcher-error-details" role="region" aria-label="Full error">
				{errorDetails}
			</div>
			<div class="ui-dialog-actions">
				<button
					class="pregame-action ui-button"
					type="button"
					onclick={() => (errorDetails = null)}>Close</button
				>
			</div>
		</UiDialog>
	{/if}
	{#if editingAppSettings}<AppSettingsDialog
			onCancel={() => (editingAppSettings = false)}
		/>{/if}
	{#if managingPlugins}<LauncherPluginsDialog
			onCancel={() => (managingPlugins = false)}
		/>{/if}
	{#if browsingServers}
		<ServerDirectoryDialog
			onCancel={() => (browsingServers = false)}
			onAdded={async (id) => {
				await refresh();
				if (id !== null) {
					selectedServerId = id;
					await chooseProfile("");
				}
			}}
		/>
	{/if}
	{#if editor}
		<UiDialog
			className="launcher-editor"
			initialFocus={editor.kind === "new-profile" ? "input" : undefined}
			title={editor.kind === "server"
				? "Server"
				: editor.kind === "new-profile"
					? "Save to new profile"
					: "Confirm action"}
			onCancel={() => {
				if (!busy) editor = null;
			}}
			dismissOnBackdrop={!busy}
		>
			<form
				class="launcher-editor-form"
				onsubmit={(event) => {
					event.preventDefault();
					void saveEditor();
				}}
			>
				{#if editor.kind === "server"}
					<label
						>Name<input
							class="ui-input"
							required
							pattern={".*\\S.*"}
							bind:value={editor.name}
							disabled={busy}
						/></label
					>
					<label
						>Host<input
							class="ui-input"
							required
							pattern={".*\\S.*"}
							bind:value={editor.host}
							disabled={busy}
						/></label
					>
					<label
						>Port<input
							class="ui-input"
							type="number"
							required
							min="1"
							max="65535"
							bind:value={editor.port}
							disabled={busy}
						/></label
					>
					<details class="ui-disclosure ui-disclosure-section">
						<summary>Advanced</summary>
						<div class="launcher-advanced-content ui-disclosure-body ui-inset">
							<div class="launcher-content-field">
								<label for="server-content-path">Content path override</label>
								<div class="launcher-content-input">
									<input
										id="server-content-path"
										class="ui-input"
										bind:value={editor.contentPath}
										placeholder="Use application default"
										disabled={busy}
									/>
									<div class="launcher-content-actions">
										{#if editor.contentPath}
											<button
												class="ui-button ui-icon-button pregame-quiet"
												type="button"
												aria-label="Clear content path"
												title="Clear content path"
												disabled={busy}
												onclick={() => {
													if (editor?.kind === "server")
														editor.contentPath = "";
												}}>×</button
											>
										{/if}
										<button
											class="ui-button ui-icon-button pregame-quiet"
											aria-label="Browse content folder"
											title="Browse content folder"
											type="button"
											disabled={busy}
											onclick={() => {
												const draft = editor;
												if (draft?.kind !== "server") return;
												void run(async () => {
													const selected = await transport.chooseContentPath(
														draft.contentPath === "" ? null : draft.contentPath,
													);
													if (selected !== null) draft.contentPath = selected;
												});
											}}>…</button
										>
									</div>
								</div>
							</div>
							<div class="launcher-content-field">
								<div class="launcher-overlay-header">
									<label for="server-overlay-mode">Asset overlays</label>
									<button
										class="launcher-inline-link"
										type="button"
										onclick={() => void transport.openOverlayDocs()}
										>What are overlays?</button
									>
								</div>
								<select
									id="server-overlay-mode"
									class="ui-input"
									bind:value={editor.overlayMode}
									disabled={busy}
								>
									<option value="auto">Auto (.well-known)</option>
									<option value="custom">Custom manifest URL</option>
									<option value="disabled">Disabled</option>
								</select>
								{#if editor.overlayMode === "custom"}
									<div class="launcher-content-input">
										<input
											id="server-overlay-url"
											class="ui-input"
											type="url"
											required
											bind:value={editor.overlayManifestUrl}
											placeholder="https://assets.example.com/manifest.json"
											disabled={busy}
										/>
										{#if editor.overlayManifestUrl}
											<div class="launcher-content-actions">
												<button
													class="ui-button ui-icon-button pregame-quiet"
													type="button"
													aria-label="Clear manifest URL"
													title="Clear manifest URL"
													disabled={busy}
													onclick={() => {
														if (editor?.kind === "server")
															editor.overlayManifestUrl = "";
													}}>×</button
												>
											</div>
										{/if}
									</div>
								{/if}
								{#if editor.mode === "edit"}
									<div class="launcher-overlay-cache-row">
										<small>
											{#if serverOverlayCache === null}
												Checking cached packs…
											{:else if serverOverlayCache.packCount === 0}
												No cached overlay packs
											{:else}
												{formatOverlayBytes(serverOverlayCache.totalBytes)} cached
												({serverOverlayCache.packCount}
												{serverOverlayCache.packCount === 1 ? "pack" : "packs"})
											{/if}
										</small>
										<button
											class="ui-button pregame-quiet"
											type="button"
											disabled={busy ||
												serverOverlayCache === null ||
												serverOverlayCache.packCount === 0}
											onclick={() => void clearServerOverlayCache()}
											>Clear cache</button
										>
									</div>
								{/if}
							</div>
						</div>
					</details>
				{:else if editor.kind === "new-profile"}
					<label
						>Profile name<input
							class="ui-input"
							required
							pattern={".*\\S.*"}
							bind:value={editor.name}
							disabled={busy}
						/></label
					>
				{:else if editor.kind === "delete-server"}
					<p>
						Delete {editor.value.name} and all of its launch profiles? Game settings
						and character captures are retained.
					</p>
				{:else if editor.kind === "delete-profile"}
					<p>Delete {editor.value.name} and its saved credentials?</p>
				{/if}
				{#if failure}<p role="alert">{failure}</p>{/if}
				<div class="ui-dialog-actions">
					<button
						class="pregame-action ui-button"
						disabled={busy}
						type="button"
						onclick={() => (editor = null)}>Cancel</button
					>
					<button class="pregame-action ui-button" disabled={busy} type="submit"
						>{editor.kind === "server" || editor.kind === "new-profile"
							? "Save"
							: "Confirm"}</button
					>
				</div>
			</form>
		</UiDialog>
	{/if}
	{#if overlaySync?.kind === "progress"}
		<UiDialog
			className="launcher-dialog"
			title="Preparing server assets"
			onCancel={() => void transport.cancelOverlaySync()}
		>
			<div class="ui-body launcher-overlay-dialog">
				<p role="status">
					{#if overlaySync.progress.phase === "converting"}
						Preparing pack {overlaySync.progress.packIndex} of
						{overlaySync.progress.packCount}…
					{:else}
						Downloading pack {overlaySync.progress.packIndex} of
						{overlaySync.progress.packCount}
						({formatOverlayBytes(overlaySync.progress.downloadedBytes)} /
						{formatOverlayBytes(overlaySync.progress.totalBytes)})…
					{/if}
				</p>
				<div class="ui-dialog-actions">
					<button
						class="pregame-action ui-button"
						type="button"
						onclick={() => void transport.cancelOverlaySync()}>Cancel</button
					>
				</div>
			</div>
		</UiDialog>
	{:else if overlaySync?.kind === "failed"}
		<UiDialog
			className="launcher-dialog"
			title="Server asset overlays"
			onCancel={() => (overlaySync = null)}
		>
			<div class="ui-body launcher-overlay-dialog">
				<p>
					Could not prepare custom assets for {overlaySync.serverName}.
				</p>
				<p role="alert" class="launcher-overlay-error">{overlaySync.message}</p>
				<div class="ui-dialog-actions launcher-overlay-recovery-actions">
					<button
						class="pregame-action ui-button"
						type="button"
						disabled={busy}
						onclick={() => (overlaySync = null)}>Cancel</button
					>
					<button
						class="pregame-action ui-button"
						type="button"
						disabled={busy}
						onclick={() => void play("none")}>Play Without Overlays</button
					>
					{#if overlaySync.canUseCached}
						<button
							class="pregame-action ui-button"
							type="button"
							disabled={busy}
							onclick={() => void play("use-cached")}
							>Use Cached Overlays</button
						>
					{/if}
					<button
						class="pregame-primary pregame-action ui-button"
						type="button"
						disabled={busy}
						onclick={() => void play("sync")}>Retry</button
					>
				</div>
			</div>
		</UiDialog>
	{/if}
</PregameScreen>

{#snippet heading()}
	<header>
		<h1>Choose your world</h1>
		<p>Pick a server and account profile, then enter Dereth.</p>
	</header>
{/snippet}

<style>
	@layer components {
		.launcher-settings-icon {
			width: 1.6em;
			height: 1.6em;
		}
		.launcher-overlay-header {
			display: flex;
			align-items: baseline;
			justify-content: space-between;
			gap: 8px;
		}
		.launcher-overlay-cache-row {
			display: flex;
			align-items: center;
			justify-content: space-between;
			gap: 12px;
			margin-top: 4px;
		}
		.launcher-inline-link {
			border: 0;
			background: transparent;
			padding: 0;
			color: var(--ui-color-accent);
			font: inherit;
			font-size: 0.85em;
			text-decoration: underline;
			cursor: pointer;
		}
		.launcher-inline-link:hover {
			color: var(--ui-color-highlight);
		}
		.launcher-overlay-status {
			color: var(--ui-color-muted);
			font-size: 0.85em;
		}
		.launcher-overlay-status-error {
			color: var(--ui-color-danger, var(--ui-color-accent));
		}
		.launcher-overlay-dialog {
			display: grid;
			gap: 12px;
		}
		.launcher-overlay-error {
			overflow-wrap: anywhere;
		}
		.launcher-overlay-recovery-actions {
			flex-wrap: wrap;
		}
		.launcher-mode-tabs :global(.ui-tabs) {
			background: transparent;
			border: 0;
			gap: 4px;
			padding: 0;
		}
		.launcher-mode-tabs :global(.ui-tab) {
			background: transparent;
			border: 0;
			border-radius: 0;
			padding: 6px 12px;
			color: var(--ui-color-muted);
			font-family: var(--ui-font-heading);
			box-shadow: inset 0 -2px transparent;
		}
		.launcher-mode-tabs :global(.ui-tab:hover:not(:disabled)) {
			color: var(--ui-color-text);
		}
		.launcher-mode-tabs :global(.ui-tab[aria-selected="true"]) {
			color: var(--ui-color-highlight);
			box-shadow: inset 0 -2px var(--ui-color-accent);
		}
		.launcher-explorer-panel {
			display: grid;
			align-content: start;
		}
		.launcher {
			display: flex;
			flex-direction: column;
			gap: 16px;
			height: 100%;
			min-height: 0;
			overflow: auto;
		}
		h1,
		h2,
		p {
			margin: 0;
		}
		h1,
		h2 {
			font-family: var(--ui-font-heading);
		}
		header {
			display: grid;
			gap: 8px;
		}
		.launcher-columns {
			display: grid;
			grid-template-columns: minmax(200px, 1fr) minmax(240px, 1fr);
			gap: 24px;
			min-height: 0;
			flex: 1;
		}
		.launcher-list,
		.launcher-profile {
			display: flex;
			flex-direction: column;
			gap: 16px;
			min-height: 0;
			min-width: 0;
		}
		.launcher-profile {
			border-inline-start: 1px solid transparent;
			padding-inline-start: 24px;
			overflow: auto;
		}
		.launcher-rows {
			display: flex;
			flex-direction: column;
			gap: 8px;
			overflow: auto;
			min-height: 0;
			flex: 1;
			padding-inline-end: 8px;
			scrollbar-gutter: stable;
		}
		.launcher-server-row {
			display: grid;
			grid-template-columns: minmax(0, 1fr) auto;
			align-items: center;
			border-inline-start: 3px solid transparent;
		}
		.launcher-server-choice {
			display: grid;
			grid-template-columns: auto minmax(0, 1fr);
			align-items: center;
			gap: 8px;
			text-align: left;
			min-width: 0;
		}
		.launcher-server-label {
			display: grid;
			gap: 4px;
			min-width: 0;
			overflow-wrap: anywhere;
		}
		.launcher-selection-marker {
			display: grid;
			place-items: center;
			visibility: hidden;
		}
		.launcher-server-row[data-selected="true"] .launcher-selection-marker {
			visibility: visible;
		}
		.launcher-server-actions {
			visibility: hidden;
			padding-inline-end: 6px;
		}
		.launcher-server-row:hover .launcher-server-actions,
		.launcher-server-row:focus-within .launcher-server-actions {
			visibility: visible;
		}
		@media (hover: none) {
			.launcher-server-actions {
				visibility: visible;
			}
		}
		small,
		header p {
			color: var(--ui-color-muted);
		}
		.launcher-editor-form {
			display: grid;
			gap: var(--ui-overlay-gap);
		}
		.launcher-actions {
			display: flex;
			flex-wrap: wrap;
			gap: 8px;
		}
		.launcher-save-profile {
			margin-inline-start: auto;
		}
		.launcher-advanced-content {
			display: grid;
			gap: 16px;
		}
		.launcher-content-field {
			display: grid;
			gap: 6px;
		}
		.launcher-content-input {
			position: relative;
		}
		.launcher-content-input .ui-input {
			padding-inline-end: 54px;
		}
		.launcher-content-actions {
			display: flex;
			position: absolute;
			inset-block: 2px;
			inset-inline-end: 2px;
		}
		.launcher-content-actions .ui-icon-button {
			width: 24px;
		}
		.launcher-profile-picker,
		.launcher-password {
			display: grid;
			grid-template-columns: minmax(0, 1fr) auto;
			align-items: end;
			gap: 8px;
		}
		label {
			display: grid;
			gap: 6px;
		}
		.launcher-play {
			margin-top: auto;
		}
		.launcher-error {
			width: min(100%, 48ch);
			min-height: 0;
			display: grid;
			grid-template-columns: minmax(0, 1fr) auto;
			grid-template-rows: minmax(0, 1fr);
			align-items: center;
			gap: 12px;
			padding: 12px;
			color: var(--ui-color-danger);
		}
		.launcher-error-inspect {
			opacity: 0;
		}
		.launcher-error:hover .launcher-error-inspect,
		.launcher-error:focus-within .launcher-error-inspect {
			opacity: 1;
		}
		@media (hover: none) {
			.launcher-error-inspect {
				opacity: 1;
			}
		}
		.launcher-error-message {
			margin: 0;
			min-width: 0;
			white-space: nowrap;
			text-overflow: ellipsis;
			overflow: hidden;
		}
		.launcher-error-details {
			margin: 0;
			max-height: 55vh;
			font: inherit;
			white-space: pre-wrap;
			overflow-wrap: anywhere;
			min-height: 0;
			overflow: auto;
		}
		@media (max-width: 720px) {
			.launcher-columns {
				grid-template-columns: 1fr;
				flex: none;
			}
			.launcher-profile {
				border-inline-start: 0;
				padding-inline-start: 0;
				border-block-start: 1px solid transparent;
				padding-block-start: 24px;
			}
			.launcher-rows {
				flex: none;
				max-height: 35vh;
			}
		}
	}
</style>
