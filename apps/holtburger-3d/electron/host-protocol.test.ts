import { APP_LIFECYCLE_TUNING } from "../src/app/desktop/app-tuning.js";
import { decode } from "@msgpack/msgpack";
import { describe, expect, it, vi } from "vitest";
import { MAX_CONCURRENT_CONTENT_REQUESTS } from "../src/lib/host/host-limits.js";
import { HOST_EVENT_NAMES } from "../src/lib/host/host-transport.js";
import {
	MAX_FRAME_BYTES,
	MAX_PENDING_REQUESTS,
	PROTOCOL_VERSION,
	SidecarFrameDecoder,
	SidecarHostClient,
	ContentStartupError,
	encodeSidecarFrame,
	wireCommand,
	type SidecarProcessLike,
} from "./host-protocol.js";

describe("content startup protocol", () => {
	it("preserves a structured startup refusal when the host exits", async () => {
		const process = new FakeProcess();
		const client = new SidecarHostClient(process, "client");
		const connected = client.connect();
		process.stdout.push(
			encodeSidecarFrame({
				kind: "startup_failed",
				protocol_version: PROTOCOL_VERSION,
				failure: {
					kind: "selection",
					reason: "absent",
					message: "No archives at selected location",
				},
			}),
		);
		process.exit(1, null);
		await expect(connected).rejects.toBeInstanceOf(ContentStartupError);
		await expect(connected).rejects.toMatchObject({
			failure: { kind: "selection" },
		});
	});

	it("drains a startup diagnostic after exit before classifying process completion", async () => {
		const process = new FakeProcess();
		const client = new SidecarHostClient(process);
		const connected = client.connect();
		process.signalExit(1, null);
		process.stdout.push(
			encodeSidecarFrame({
				kind: "startup_failed",
				protocol_version: PROTOCOL_VERSION,
				failure: {
					kind: "selection",
					reason: "invalid",
					message: "Unreadable archive",
				},
			}),
		);
		process.close(1, null);
		await expect(connected).rejects.toBeInstanceOf(ContentStartupError);
	});

	it("waits for process completion after receiving a shutdown acknowledgement", async () => {
		const process = new FakeProcess();
		const client = await connect(process);
		let finished = false;
		const stopping = client.shutdown().then(() => {
			finished = true;
		});
		process.stdout.push(encodeSidecarFrame({ kind: "shutdown_ack", id: 1 }));
		await Promise.resolve();
		await Promise.resolve();
		expect(finished).toBe(false);
		process.close(0, null);
		await stopping;
		expect(process.killCount).toBe(0);
	});

	it("cancels before handshake without sending application protocol traffic", async () => {
		const process = new FakeProcess();
		const client = new SidecarHostClient(process);
		const failed = expect(client.connect()).rejects.toMatchObject({
			code: "host_exit",
		});
		await client.shutdown();
		await failed;
		expect(process.stdin.writes).toEqual([]);
		expect(process.killCount).toBe(1);
	});

	it("reports a same-chunk runtime failure before connect continuation runs", async () => {
		const process = new FakeProcess();
		const client = new SidecarHostClient(process, "client");
		const failures = vi.fn();
		client.listenContentFailures(failures);
		const connected = client.connect();
		const handshake = encodeSidecarFrame({
			kind: "handshake",
			protocol_version: PROTOCOL_VERSION,
			host_name: "test",
			host_version: "test",
			host_mode: "client",
			content_location: "/selected",
		});
		const failure = {
			kind: "resource" as const,
			namespace: "eor/portal",
			file_id: 0x01000001,
			source: "/selected",
			message: "Required model is missing",
		};
		const notification = encodeSidecarFrame({
			kind: "content_failed",
			failure,
		});
		const combined = new Uint8Array(handshake.length + notification.length);
		combined.set(handshake);
		combined.set(notification, handshake.length);
		process.stdout.push(combined);
		expect(failures).toHaveBeenCalledExactlyOnceWith(failure);
		await connected;
		expect(client.contentLocation).toBe("/selected");
		const late = vi.fn();
		client.listenContentFailures(late);
		expect(late).toHaveBeenCalledExactlyOnceWith(failure);
	});

	it("rejects an incompatible startup-failure version as a protocol error", async () => {
		const process = new FakeProcess();
		const client = new SidecarHostClient(process);
		const connected = client.connect();
		process.stdout.push(
			encodeSidecarFrame({
				kind: "startup_failed",
				protocol_version: PROTOCOL_VERSION + 1,
				failure: { kind: "selection", reason: "absent", message: "missing" },
			}),
		);
		await expect(connected).rejects.toMatchObject({
			code: "invalid_startup_failure",
		});
		expect(process.killCount).toBe(1);
	});
});

class FakeStream {
	readonly writes: Uint8Array[] = [];
	#dataListeners: Array<(chunk: Uint8Array) => void> = [];
	#errorListeners: Array<(error: Error) => void> = [];

	write(chunk: Uint8Array): boolean {
		this.writes.push(chunk);
		return true;
	}

	end(): void {}

	on(event: "data", listener: (chunk: Uint8Array) => void): this;
	on(event: "error", listener: (error: Error) => void): this;
	on(
		event: "data" | "error",
		listener: ((chunk: Uint8Array) => void) | ((error: Error) => void),
	): this {
		if (event === "data")
			this.#dataListeners.push(listener as (chunk: Uint8Array) => void);
		else this.#errorListeners.push(listener as (error: Error) => void);
		return this;
	}

	push(chunk: Uint8Array): void {
		for (const listener of this.#dataListeners) listener(chunk);
	}

	fail(error: Error): void {
		for (const listener of this.#errorListeners) listener(error);
	}
}

class FakeProcess implements SidecarProcessLike {
	readonly stdin = new FakeStream();
	readonly stdout = new FakeStream();
	#exitListeners: Array<(code: number | null, signal: string | null) => void> =
		[];
	#closeListeners: Array<(code: number | null, signal: string | null) => void> =
		[];
	#errorListeners: Array<(error: Error) => void> = [];
	killCount = 0;

	on(
		event: "exit" | "close",
		listener: (code: number | null, signal: string | null) => void,
	): this;
	on(event: "error", listener: (error: Error) => void): this;
	on(
		event: "exit" | "close" | "error",
		listener:
			| ((code: number | null, signal: string | null) => void)
			| ((error: Error) => void),
	): this {
		if (event === "exit") {
			this.#exitListeners.push(
				listener as (code: number | null, signal: string | null) => void,
			);
		} else if (event === "close") {
			this.#closeListeners.push(
				listener as (code: number | null, signal: string | null) => void,
			);
		} else {
			this.#errorListeners.push(listener as (error: Error) => void);
		}
		return this;
	}

	kill(): boolean {
		this.killCount += 1;
		this.exit(0, null);
		return true;
	}

	failSpawn(error: Error): void {
		for (const listener of this.#errorListeners) listener(error);
		this.close(null, null);
	}

	exit(code: number | null, signal: string | null): void {
		this.signalExit(code, signal);
		this.close(code, signal);
	}

	signalExit(code: number | null, signal: string | null): void {
		for (const listener of this.#exitListeners) listener(code, signal);
	}

	close(code: number | null, signal: string | null): void {
		for (const listener of this.#closeListeners) listener(code, signal);
	}
}

async function connect(
	process: FakeProcess,
	protocolVersion = PROTOCOL_VERSION,
	hostMode: "explorer" | "client" = "explorer",
): Promise<SidecarHostClient> {
	const client = new SidecarHostClient(process, hostMode);
	const connected = client.connect();
	process.stdout.push(
		encodeSidecarFrame({
			kind: "handshake",
			protocol_version: protocolVersion,
			host_name: "holtburger-3d-host",
			host_version: "test",
			host_mode: hostMode,
			content_location: "/content",
		}),
	);
	await connected;
	return client;
}

function decodeWritten(stream: FakeStream): Record<string, unknown> {
	const frame = stream.writes.at(-1);
	if (!frame) throw new Error("fake process did not receive a frame");
	const length = new DataView(frame.buffer, frame.byteOffset, 4).getUint32(
		0,
		true,
	);
	return JSON.parse(
		JSON.stringify({ length, payload: frame.subarray(4, 4 + length) }),
	) as Record<string, unknown>;
}

describe("SidecarFrameDecoder", () => {
	it("handles fragmented and coalesced frames", () => {
		const decoder = new SidecarFrameDecoder();
		const first = encodeSidecarFrame({
			kind: "handshake",
			protocol_version: 1,
			host_name: "holtburger-3d-host",
			host_version: "test",
			host_mode: "explorer",
			content_location: "/content",
		});
		const second = encodeSidecarFrame({ kind: "shutdown_ack", id: 4 });
		const merged = new Uint8Array(first.length + second.length);
		merged.set(first);
		merged.set(second, first.length);
		expect(decoder.push(merged.subarray(0, 3))).toEqual([]);
		expect(decoder.push(merged.subarray(3))).toHaveLength(2);
	});

	it("validates a frame assembled from one-byte chunks", () => {
		const decoder = new SidecarFrameDecoder();
		const encoded = encodeSidecarFrame({ kind: "shutdown_ack", id: 9 });
		const frames = [];
		for (const byte of encoded)
			frames.push(...decoder.push(Uint8Array.of(byte)));
		expect(frames).toEqual([{ kind: "shutdown_ack", id: 9 }]);
	});

	it("rejects the exact announced oversize before allocation", () => {
		const decoder = new SidecarFrameDecoder();
		const prefix = new Uint8Array(4);
		new DataView(prefix.buffer).setUint32(0, MAX_FRAME_BYTES + 1, true);
		expect(() => decoder.push(prefix)).toThrow(/exceeding/);
	});

	it("accepts every event in the canonical host inventory", () => {
		for (const event of HOST_EVENT_NAMES) {
			const decoder = new SidecarFrameDecoder();
			expect(
				decoder.push(
					encodeSidecarFrame({
						kind: "event",
						event: { event, payload: null },
					}),
				),
			).toHaveLength(1);
		}
	});
});

describe("wireCommand", () => {
	it("retains fields alongside request without accepting a command override", () => {
		const request = { animationId: "0x01000001" };
		expect(
			wireCommand("load_animation", {
				command: "shutdown",
				request,
				revision: 42,
			}),
		).toEqual({ command: "load_animation", request, revision: 42 });
	});

	it("unwraps the existing capability envelopes at the Rust protocol boundary", () => {
		expect(
			wireCommand("load_animation", { request: { animationId: "0x01000001" } }),
		).toEqual({
			command: "load_animation",
			request: { animationId: "0x01000001" },
		});
		expect(
			wireCommand("start_physical_fly", {
				registration: { residency: {}, scenePosition: [0, 0, 0] },
			}),
		).toEqual({
			command: "start_physical_fly",
			registration: { residency: {}, scenePosition: [0, 0, 0] },
		});
		expect(
			wireCommand("despawn_explorer_entity", { guid: 7, generation: 2 }),
		).toEqual({ command: "despawn_explorer_entity", guid: 7, generation: 2 });
		expect(
			wireCommand("select_client_character", { guid: 0x50000007 }),
		).toEqual({ command: "select_client_character", guid: 0x50000007 });
		expect(
			wireCommand("replace_client_drive", {
				request: {
					kind: "acquire",
					drive: {
						gait: "run",
						longitudinal: "forward",
						lateral: "right",
						turning: null,
					},
				},
			}),
		).toEqual({
			command: "replace_client_drive",
			request: {
				kind: "acquire",
				drive: {
					gait: "run",
					longitudinal: "forward",
					lateral: "right",
					turning: null,
				},
			},
		});
		expect(
			wireCommand("queue_client_character_motion_event", {
				request: {
					kind: "begin-jump",
					sequence: 8,
					drive: {
						gait: "run",
						longitudinal: null,
						lateral: null,
						turning: "left",
					},
				},
			}),
		).toEqual({
			command: "queue_client_character_motion_event",
			request: {
				kind: "begin-jump",
				sequence: 8,
				drive: {
					gait: "run",
					longitudinal: null,
					lateral: null,
					turning: "left",
				},
			},
		});
		expect(
			wireCommand("acknowledge_client_world_reveal", {
				worldGeneration: 7,
			}),
		).toEqual({
			command: "acknowledge_client_world_reveal",
			worldGeneration: 7,
		});
	});
});

describe("SidecarHostClient", () => {
	it("preserves optional Fill Components intent in the vendor preview frame", async () => {
		const process = new FakeProcess();
		const client = await connect(process, PROTOCOL_VERSION, "client");
		const draft = { vendor: 100, buys: [], sells: [] };
		const preview = { kind: "rejected", reason: "Vendor closed" };
		for (const [index, fill] of [
			undefined,
			{},
			{ category: "scarab", budget: 300 },
		].entries()) {
			const args = fill === undefined ? { draft } : { draft, fill };
			const reply = client.invoke("preview_client_vendor", args);
			await Promise.resolve();
			const frame = process.stdin.writes.at(-1);
			if (frame === undefined) throw new Error("No vendor preview frame");
			const id = index + 1;
			expect(decode(frame.subarray(4))).toEqual({
				kind: "request",
				id,
				command: { command: "preview_client_vendor", ...args },
			});
			process.stdout.push(
				encodeSidecarFrame({
					kind: "response",
					id,
					result: { Ok: { kind: "json", value: preview } },
				}),
			);
			expect(await reply).toEqual(preview);
		}
	});

	it("retains resource rejection facts without producing a native recovery event", async () => {
		const process = new FakeProcess();
		const client = await connect(process);
		const failures: unknown[] = [];
		client.listenContentFailures((failure) => failures.push(failure));
		const request = client.invoke("load_animation", {
			request: { animationId: "0x0300055b" },
		});
		const resource = {
			kind: "missing",
			namespace: "eor/portal",
			file_id: 0x0300055b,
		};
		const rejected = expect(request).rejects.toMatchObject({
			code: "application_error",
			resource,
		});
		await new Promise((resolve) => setTimeout(resolve, 0));
		process.stdout.push(
			encodeSidecarFrame({
				kind: "response",
				id: 1,
				result: {
					Err: {
						code: "application_error",
						message: "Missing animation",
						resource,
					},
				},
			}),
		);
		await rejected;
		expect(failures).toEqual([]);
	});
	it("negotiates, multiplexes responses, delivers events, and shuts down", async () => {
		const process = new FakeProcess();
		const client = await connect(process);
		expect(process.stdin.writes).toHaveLength(1);

		const events: unknown[] = [];
		await client.listen("explorer-fixed-tick", (payload) =>
			events.push(payload),
		);
		const first = client.invoke("host_status");
		const second = client.invoke("start_simulation_interest_session");
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(process.stdin.writes).toHaveLength(3);
		process.stdout.push(
			encodeSidecarFrame({
				kind: "event",
				event: {
					event: "explorer-fixed-tick",
					payload: { epoch: 1 },
				},
			}),
		);
		process.stdout.push(
			encodeSidecarFrame({
				kind: "response",
				id: 1,
				result: { Ok: { kind: "json", value: { status: "ready" } } },
			}),
		);
		process.stdout.push(
			encodeSidecarFrame({
				kind: "response",
				id: 2,
				result: { Ok: { kind: "json", value: 17 } },
			}),
		);
		expect(await first).toEqual({ status: "ready" });
		expect(await second).toBe(17);
		expect(events).toEqual([{ epoch: 1 }]);

		const shutdown = client.shutdown();
		const shutdownFrame = decodeWritten(process.stdin);
		expect(shutdownFrame.length).toBeGreaterThan(0);
		process.stdout.push(encodeSidecarFrame({ kind: "shutdown_ack", id: 3 }));
		process.exit(0, null);
		await shutdown;
	});

	it("rejects pending and future requests after malformed host output", async () => {
		const process = new FakeProcess();
		const client = await connect(process);
		const pending = client.invoke("host_status");
		process.stdout.push(
			encodeSidecarFrame({
				kind: "response",
				id: "not-a-request-id",
				result: { Ok: { kind: "unit" } },
			}),
		);
		await expect(pending).rejects.toMatchObject({ code: "malformed_frame" });
		await expect(client.invoke("host_status")).rejects.toMatchObject({
			code: "malformed_frame",
		});
		expect(process.killCount).toBe(1);
	});

	it("reports a child spawn failure instead of waiting forever for a handshake", async () => {
		const process = new FakeProcess();
		const client = new SidecarHostClient(process);
		process.failSpawn(new Error("executable missing"));
		await expect(client.connect()).rejects.toMatchObject({
			code: "host_spawn",
		});
	});

	it("turns a broken stdout stream into one terminal client failure", async () => {
		const process = new FakeProcess();
		const client = new SidecarHostClient(process);
		process.stdout.fail(new Error("read failed"));
		await expect(client.connect()).rejects.toMatchObject({
			code: "host_stdout",
		});
		expect(process.killCount).toBe(1);
	});

	it("rejects an incompatible handshake and terminates the host", async () => {
		const process = new FakeProcess();
		await expect(connect(process, PROTOCOL_VERSION + 1)).rejects.toMatchObject({
			code: "incompatible_protocol",
		});
		expect(process.killCount).toBe(1);
	});

	it("rejects a sidecar that selected a different host mode", async () => {
		const process = new FakeProcess();
		const client = new SidecarHostClient(process, "explorer");
		const connected = client.connect();
		process.stdout.push(
			encodeSidecarFrame({
				kind: "handshake",
				protocol_version: PROTOCOL_VERSION,
				host_name: "holtburger-3d-host",
				host_version: "test",
				host_mode: "client",
				content_location: "/content",
			}),
		);
		await expect(connected).rejects.toMatchObject({
			code: "host_mode_mismatch",
		});
		expect(process.killCount).toBe(1);
	});

	it("sends client startup privately and clears the retained password", async () => {
		const process = new FakeProcess();
		const client = await connect(process, PROTOCOL_VERSION, "client");
		const startup = {
			contentPath: "/assets/profile",
			host: "127.0.0.1",
			port: 9000,
			account: "account",
			password: "secret",
		};
		const request = client.startClient(startup);
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(process.stdin.writes).toHaveLength(2);
		expect(Buffer.concat(process.stdin.writes).toString()).not.toContain(
			"/assets/profile",
		);
		process.stdout.push(
			encodeSidecarFrame({
				kind: "response",
				id: 1,
				result: { Ok: { kind: "unit" } },
			}),
		);
		await request;
		expect(startup.password).toBe("");
	});

	it("rejects pending and future requests when the host crashes", async () => {
		const process = new FakeProcess();
		const client = await connect(process);
		const pending = client.invoke("host_status");
		await Promise.resolve();
		process.exit(17, null);

		await expect(pending).rejects.toMatchObject({ code: "host_exit" });
		await expect(client.invoke("host_status")).rejects.toMatchObject({
			code: "host_exit",
		});
		expect(process.killCount).toBe(0);
	});

	it("preserves structured application errors", async () => {
		const process = new FakeProcess();
		const client = await connect(process);
		const request = client.invoke("host_status");
		await Promise.resolve();
		process.stdout.push(
			encodeSidecarFrame({
				kind: "response",
				id: 1,
				result: {
					Err: { code: "content_missing", message: "content is absent" },
				},
			}),
		);
		await expect(request).rejects.toMatchObject({
			code: "content_missing",
			message: "content is absent",
		});
	});

	it("bounds renderer requests awaiting host responses", async () => {
		const process = new FakeProcess();
		const client = await connect(process);
		const pending: Promise<unknown>[] = [];
		for (let index = 0; index < MAX_PENDING_REQUESTS; index += 1) {
			pending.push(client.invoke("host_status").catch(() => undefined));
		}
		await Promise.resolve();
		await expect(client.invoke("host_status")).rejects.toMatchObject({
			code: "pending_limit",
		});
		process.exit(17, null);
		await Promise.all(pending);
	});

	it("force-terminates a host that does not acknowledge shutdown", async () => {
		const process = new FakeProcess();
		const client = await connect(process);
		vi.useFakeTimers();
		try {
			const shutdown = client.shutdown();
			const rejected = expect(shutdown).rejects.toMatchObject({
				code: "shutdown_timeout",
			});
			await vi.advanceTimersByTimeAsync(
				APP_LIFECYCLE_TUNING.sidecarShutdownGraceMs,
			);
			await rejected;
			expect(process.killCount).toBe(1);
		} finally {
			vi.useRealTimers();
		}
	});
});

/** Decode requests emitted by the real client so admission tests can hold and settle wire calls. */
function writtenRequests(
	process: FakeProcess,
): Array<{ id: number; command: { command: string } }> {
	return process.stdin.writes.flatMap((bytes) => {
		const frame = decode(bytes.subarray(4)) as {
			kind: string;
			id: number;
			command: { command: string };
		};
		return frame.kind === "request" ? [frame] : [];
	});
}

function replyUnit(process: FakeProcess, id: number): void {
	process.stdout.push(
		encodeSidecarFrame({
			kind: "response",
			id,
			result: { Ok: { kind: "unit" } },
		}),
	);
}

/** Drain promise continuations without advancing timer-based host timeouts. */
async function flushRequests(): Promise<void> {
	await new Promise<void>((resolve) => setImmediate(resolve));
}

describe("connection-wide content admission", () => {
	it("bounds mixed content bursts while status and movement bypass the queue", async () => {
		const process = new FakeProcess();
		const client = await connect(process);
		const commands = [
			"load_animation",
			"load_texture_pixels",
			"load_audio",
			"prepare_ui_icons",
		] as const;
		const requests = Array.from(
			{ length: MAX_PENDING_REQUESTS + 1 },
			(_, index) =>
				client.invoke(commands[index % commands.length], {
					request: { fixtureId: index },
				}),
		);
		await flushRequests();
		expect(writtenRequests(process)).toHaveLength(
			MAX_CONCURRENT_CONTENT_REQUESTS,
		);
		expect(MAX_CONCURRENT_CONTENT_REQUESTS).toBeLessThan(MAX_PENDING_REQUESTS);
		const status = client.invoke("host_status");
		const movement = client.invoke("set_physical_fly_intent", { request: {} });
		await flushRequests();
		const bypass = writtenRequests(process).slice(
			MAX_CONCURRENT_CONTENT_REQUESTS,
		);
		expect(bypass.map((frame) => frame.command.command)).toEqual([
			"host_status",
			"set_physical_fly_intent",
		]);
		for (const frame of bypass) replyUnit(process, frame.id);
		await Promise.all([status, movement]);
		let replied = MAX_CONCURRENT_CONTENT_REQUESTS + bypass.length;
		for (const frame of writtenRequests(process).slice(
			0,
			MAX_CONCURRENT_CONTENT_REQUESTS,
		))
			replyUnit(process, frame.id);
		while (replied < requests.length + bypass.length) {
			await flushRequests();
			const batch = writtenRequests(process).slice(replied);
			expect(batch.length).toBeGreaterThan(0);
			expect(batch.length).toBeLessThanOrEqual(MAX_CONCURRENT_CONTENT_REQUESTS);
			for (const frame of batch) replyUnit(process, frame.id);
			replied += batch.length;
		}
		await Promise.all(requests);
		process.close(0, null);
	});

	it("releases admission after a content rejection without failing the connection", async () => {
		const process = new FakeProcess();
		const client = await connect(process);
		const results = Promise.allSettled(
			Array.from({ length: MAX_CONCURRENT_CONTENT_REQUESTS + 1 }, () =>
				client.invoke("load_animation"),
			),
		);
		await flushRequests();
		const dispatched = writtenRequests(process);
		const failure = {
			code: "application_error",
			message: "Animation missing",
			resource: {
				kind: "missing",
				namespace: "eor/portal",
				file_id: 0x03ffffff,
			},
		};
		process.stdout.push(
			encodeSidecarFrame({
				kind: "response",
				id: dispatched[0].id,
				result: { Err: failure },
			}),
		);
		await flushRequests();
		expect(writtenRequests(process)).toHaveLength(
			MAX_CONCURRENT_CONTENT_REQUESTS + 1,
		);
		for (const frame of writtenRequests(process).slice(1))
			replyUnit(process, frame.id);
		const settled = await results;
		expect(settled[0]).toMatchObject({ status: "rejected", reason: failure });
		expect(
			settled.slice(1).every((result) => result.status === "fulfilled"),
		).toBe(true);
		const status = client.invoke("host_status");
		await flushRequests();
		const statusFrame = writtenRequests(process).at(-1);
		if (statusFrame === undefined) throw new Error("Expected status request");
		replyUnit(process, statusFrame.id);
		await status;
		process.close(0, null);
	});

	it("rejects active, queued, and future content with the same host failure", async () => {
		const process = new FakeProcess();
		const client = await connect(process);
		const results = Promise.allSettled(
			Array.from({ length: MAX_CONCURRENT_CONTENT_REQUESTS + 1 }, () =>
				client.invoke("load_animation"),
			),
		);
		await flushRequests();
		process.stdout.push(Uint8Array.of(1, 0, 0, 0, 0xc1));
		const failures = await results;
		for (const result of failures)
			expect(result).toMatchObject({
				status: "rejected",
				reason: { code: "malformed_frame" },
			});
		const first = failures[0];
		if (first.status !== "rejected") throw new Error("Expected host failure");
		await expect(client.invoke("load_audio")).rejects.toBe(first.reason);
		for (const result of failures)
			if (result.status === "rejected")
				expect(result.reason).toBe(first.reason);
		expect(writtenRequests(process)).toHaveLength(
			MAX_CONCURRENT_CONTENT_REQUESTS,
		);
	});

	it("settles queued content when startup fails before handshake", async () => {
		const process = new FakeProcess();
		const client = new SidecarHostClient(process);
		const connected = client.connect().catch((error: unknown) => error);
		const results = Promise.allSettled(
			Array.from({ length: MAX_CONCURRENT_CONTENT_REQUESTS + 1 }, () =>
				client.invoke("load_animation"),
			),
		);
		process.close(1, null);
		const failure = await connected;
		for (const result of await results)
			expect(result).toEqual({ status: "rejected", reason: failure });
		expect(process.stdin.writes).toHaveLength(0);
	});

	it("cancels queued content on shutdown but recognizes replies to dispatched requests", async () => {
		const process = new FakeProcess();
		const client = await connect(process);
		const results = Promise.allSettled(
			Array.from({ length: MAX_CONCURRENT_CONTENT_REQUESTS + 1 }, () =>
				client.invoke("load_animation"),
			),
		);
		await flushRequests();
		const stopping = client.shutdown();
		await expect(client.invoke("host_status")).rejects.toMatchObject({
			code: "host_shutdown",
		});
		for (const frame of writtenRequests(process)) replyUnit(process, frame.id);
		const settled = await results;
		expect(
			settled.filter((result) => result.status === "fulfilled"),
		).toHaveLength(MAX_CONCURRENT_CONTENT_REQUESTS);
		expect(settled.at(-1)).toMatchObject({
			status: "rejected",
			reason: { code: "host_shutdown" },
		});
		expect(writtenRequests(process)).toHaveLength(
			MAX_CONCURRENT_CONTENT_REQUESTS,
		);
		process.stdout.push(
			encodeSidecarFrame({
				kind: "shutdown_ack",
				id: MAX_CONCURRENT_CONTENT_REQUESTS + 1,
			}),
		);
		process.close(0, null);
		await stopping;
		expect(process.killCount).toBe(0);
	});
});
