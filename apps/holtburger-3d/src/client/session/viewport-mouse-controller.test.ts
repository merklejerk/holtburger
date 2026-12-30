import { describe, expect, it, vi } from "vitest";
import type { ClientMouseConfiguration } from "../../lib/input/input-contract";
import { ViewportInputGate } from "../../lib/input/viewport-input-gate";
import { VIEWPORT_DRAG_THRESHOLD_PIXELS } from "../../lib/input/viewport-pointer-gesture";
import { ClientViewportMouseController } from "./viewport-mouse-controller";

function mouseEvent(
	type: "mousedown" | "mousemove" | "mouseup",
	init: {
		readonly target?: EventTarget;
		readonly button?: number;
		readonly buttons?: number;
		readonly movementX?: number;
		readonly movementY?: number;
		readonly clientX?: number;
		readonly clientY?: number;
		readonly detail?: number;
	},
): MouseEvent {
	const event = new Event(type, { cancelable: true });
	Object.defineProperty(event, "target", {
		value: init.target ?? null,
		configurable: true,
	});
	return Object.assign(event, {
		button: init.button ?? 0,
		buttons: init.buttons ?? 0,
		movementX: init.movementX ?? 0,
		movementY: init.movementY ?? 0,
		clientX: init.clientX ?? 0,
		clientY: init.clientY ?? 0,
		detail: init.detail ?? 1,
	}) as MouseEvent;
}

function createFixture(options?: { readonly mouseMovement?: boolean }) {
	const view = new EventTarget();
	const doc = Object.assign(new EventTarget(), {
		defaultView: view,
		pointerLockElement: null as Element | null,
		exitPointerLock: vi.fn(),
	});
	const attributes = new Set<string>();
	const canvas = Object.assign(new EventTarget(), {
		ownerDocument: doc,
		requestPointerLock: vi.fn(),
		toggleAttribute(name: string, force?: boolean) {
			const next = force ?? !attributes.has(name);
			if (next) attributes.add(name);
			else attributes.delete(name);
			return next;
		},
		removeAttribute(name: string) {
			attributes.delete(name);
		},
	}) as unknown as HTMLCanvasElement;
	const gate = new ViewportInputGate();
	const input: ClientMouseConfiguration = {
		mouseMovement: options?.mouseMovement ?? true,
		invertCameraHorizontal: false,
		invertCameraVertical: false,
		invertSteeringHorizontal: false,
		invertSteeringVertical: false,
	};
	const onSelect = vi.fn();
	const onExamine = vi.fn();
	const onJump = vi.fn();
	const onPosition = vi.fn();
	const onCameraBlocked = vi.fn();
	const controller = new ClientViewportMouseController({
		canvas,
		gate,
		input: () => input,
		camera: () => null,
		precise: () => false,
		yawRadiansPerPixel: 0.01,
		movement: {
			onForward: vi.fn(),
			onTurn: vi.fn(),
			onCancelTurn: vi.fn(),
			onError: vi.fn(),
		},
		onSelect,
		onExamine,
		onJump,
		onPosition,
		onCameraBlocked,
	});
	return {
		view,
		canvas,
		input,
		onSelect,
		onExamine,
		onCameraBlocked,
		destroy: () => controller.destroy(),
	};
}

describe("ClientViewportMouseController blocked camera notifications", () => {
	it("preserves select and examine clicks without notifying when camera is unavailable", () => {
		const f = createFixture();
		try {
			f.view.dispatchEvent(
				mouseEvent("mousedown", {
					target: f.canvas,
					button: 0,
					buttons: 1,
					clientX: 10,
					clientY: 20,
				}),
			);
			f.view.dispatchEvent(
				mouseEvent("mouseup", {
					target: f.canvas,
					button: 0,
					buttons: 0,
					clientX: 10,
					clientY: 20,
				}),
			);
			f.view.dispatchEvent(
				mouseEvent("mousedown", {
					target: f.canvas,
					button: 2,
					buttons: 2,
					clientX: 30,
					clientY: 40,
				}),
			);
			f.view.dispatchEvent(
				mouseEvent("mouseup", {
					target: f.canvas,
					button: 2,
					buttons: 0,
					clientX: 30,
					clientY: 40,
				}),
			);
			expect(f.onSelect).toHaveBeenCalledWith(10, 20, false);
			expect(f.onExamine).toHaveBeenCalledWith(30, 40);
			expect(f.onCameraBlocked).not.toHaveBeenCalled();
		} finally {
			f.destroy();
		}
	});

	it("notifies once per orbit drag gesture and suppresses the click release", () => {
		const f = createFixture();
		const dragStep = VIEWPORT_DRAG_THRESHOLD_PIXELS + 1;
		try {
			f.view.dispatchEvent(
				mouseEvent("mousedown", { target: f.canvas, button: 0, buttons: 1 }),
			);
			f.view.dispatchEvent(
				mouseEvent("mousemove", { buttons: 1, movementX: dragStep }),
			);
			f.view.dispatchEvent(
				mouseEvent("mousemove", { buttons: 1, movementX: dragStep }),
			);
			f.view.dispatchEvent(
				mouseEvent("mouseup", { target: f.canvas, button: 0, buttons: 0 }),
			);
			expect(f.onCameraBlocked).toHaveBeenCalledTimes(1);
			expect(f.onSelect).not.toHaveBeenCalled();

			// A fresh drag notifies again.
			f.view.dispatchEvent(
				mouseEvent("mousedown", { target: f.canvas, button: 0, buttons: 1 }),
			);
			f.view.dispatchEvent(
				mouseEvent("mousemove", { buttons: 1, movementY: dragStep }),
			);
			f.view.dispatchEvent(
				mouseEvent("mouseup", { target: f.canvas, button: 0, buttons: 0 }),
			);
			expect(f.onCameraBlocked).toHaveBeenCalledTimes(2);
		} finally {
			f.destroy();
		}
	});

	it("notifies on right-drag only when mouse movement/steering is enabled", () => {
		const dragStep = VIEWPORT_DRAG_THRESHOLD_PIXELS + 1;

		const enabled = createFixture({ mouseMovement: true });
		try {
			enabled.view.dispatchEvent(
				mouseEvent("mousedown", {
					target: enabled.canvas,
					button: 2,
					buttons: 2,
				}),
			);
			enabled.view.dispatchEvent(
				mouseEvent("mousemove", { buttons: 2, movementX: dragStep }),
			);
			enabled.view.dispatchEvent(
				mouseEvent("mouseup", {
					target: enabled.canvas,
					button: 2,
					buttons: 0,
				}),
			);
			expect(enabled.onCameraBlocked).toHaveBeenCalledTimes(1);
			expect(enabled.onExamine).not.toHaveBeenCalled();
		} finally {
			enabled.destroy();
		}

		const disabled = createFixture({ mouseMovement: false });
		try {
			disabled.view.dispatchEvent(
				mouseEvent("mousedown", {
					target: disabled.canvas,
					button: 2,
					buttons: 2,
				}),
			);
			disabled.view.dispatchEvent(
				mouseEvent("mousemove", { buttons: 2, movementX: dragStep }),
			);
			disabled.view.dispatchEvent(
				mouseEvent("mouseup", {
					target: disabled.canvas,
					button: 2,
					buttons: 0,
				}),
			);
			expect(disabled.onCameraBlocked).not.toHaveBeenCalled();
		} finally {
			disabled.destroy();
		}
	});
});
