import { describe, expect, it } from "vitest";
import { ClientWindowTitleTracker, formatWindowTitle } from "./window-title";

describe("formatWindowTitle", () => {
	it("formats launcher and explorer titles with optional release-host suffix", () => {
		expect(formatWindowTitle({ kind: "launcher" })).toBe("Holtburger");
		expect(formatWindowTitle({ kind: "launcher" }, { releaseHost: true })).toBe(
			"Holtburger (release host)",
		);
		expect(formatWindowTitle({ kind: "explorer" })).toBe(
			"Holtburger 3D Explorer",
		);
		expect(formatWindowTitle({ kind: "explorer" }, { releaseHost: true })).toBe(
			"Holtburger 3D Explorer (release host)",
		);
	});

	it("places player and account identity ahead of the app title", () => {
		expect(
			formatWindowTitle({
				kind: "client",
				accountName: "myacct",
				playerName: null,
			}),
		).toBe("myacct — Holtburger 3D");
		expect(
			formatWindowTitle({
				kind: "client",
				accountName: "myacct",
				playerName: "Mira",
			}),
		).toBe("Mira (myacct) — Holtburger 3D");
		expect(
			formatWindowTitle(
				{
					kind: "client",
					accountName: "myacct",
					playerName: "Mira",
				},
				{ releaseHost: true },
			),
		).toBe("Mira (myacct) — Holtburger 3D (release host)");
	});

	it("handles missing or whitespace-only identity segments gracefully", () => {
		expect(
			formatWindowTitle({
				kind: "client",
				accountName: "  ",
				playerName: "Mira",
			}),
		).toBe("Mira — Holtburger 3D");
		expect(
			formatWindowTitle({
				kind: "client",
				accountName: null,
				playerName: "  ",
			}),
		).toBe("Holtburger 3D");
	});
});

describe("ClientWindowTitleTracker", () => {
	it("tracks account-only pre-world, character entry, foreign-guid filtering, and logout", () => {
		const tracker = new ClientWindowTitleTracker("myacct");
		expect(tracker.title()).toBe("myacct — Holtburger 3D");

		expect(tracker.applyLocalPlayerEstablished(0x5000_0001)).toBe(
			"myacct — Holtburger 3D",
		);
		expect(tracker.applyPlayerEntered(0x5000_0001, "Mira")).toBe(
			"Mira (myacct) — Holtburger 3D",
		);
		// Ignoring another character's enter event preserves the local player name.
		expect(tracker.applyPlayerEntered(0x5000_0099, "Other")).toBe(
			"Mira (myacct) — Holtburger 3D",
		);
		// Leaving character context drops the player name while keeping the account.
		expect(tracker.clearCharacter()).toBe("myacct — Holtburger 3D");
	});

	it("syncs authoritative account and player identity from current-state snapshots", () => {
		const tracker = new ClientWindowTitleTracker("myacct", {
			releaseHost: true,
		});
		expect(
			tracker.applyCurrentState({
				characterActive: true,
				localPlayerGuid: 0x5000_0002,
				accountName: "myacct",
				playerName: "Asheron",
			}),
		).toBe("Asheron (myacct) — Holtburger 3D (release host)");

		expect(
			tracker.applyCurrentState({
				characterActive: false,
				localPlayerGuid: null,
				accountName: "myacct",
				playerName: null,
			}),
		).toBe("myacct — Holtburger 3D (release host)");
	});

	it("clears a prior character name when a new local player guid is established", () => {
		const tracker = new ClientWindowTitleTracker("myacct");
		tracker.applyPlayerEntered(0x5000_0001, "First");
		expect(tracker.applyLocalPlayerEstablished(0x5000_0002)).toBe(
			"myacct — Holtburger 3D",
		);
		expect(tracker.applyPlayerEntered(0x5000_0002, "Second")).toBe(
			"Second (myacct) — Holtburger 3D",
		);
	});
});
