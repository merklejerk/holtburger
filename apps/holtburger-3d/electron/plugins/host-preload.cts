import electron = require("electron");

const { ipcRenderer } = electron;

let pageReady = false;
let pendingPort: MessagePort | null = null;

function deliverPort(port: MessagePort): void {
	// MessagePort cannot cross Electron's contextBridge; transfer via window.postMessage.
	window.postMessage({ kind: "plugin-host:control-port" }, "*", [port]);
}

window.addEventListener("message", (event) => {
	if (
		event.source === window &&
		event.data !== null &&
		typeof event.data === "object" &&
		(event.data as { kind?: unknown }).kind === "plugin-host:script-ready"
	) {
		pageReady = true;
		if (pendingPort !== null) {
			const port = pendingPort;
			pendingPort = null;
			deliverPort(port);
		}
	}
});

ipcRenderer.on("plugin-host:control-port", (event) => {
	const port = event.ports[0];
	if (port === undefined) return;
	if (pageReady) {
		deliverPort(port);
	} else {
		pendingPort = port;
	}
});
