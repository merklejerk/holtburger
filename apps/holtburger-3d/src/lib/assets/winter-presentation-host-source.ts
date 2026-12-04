import {
	decodeWinterPresentationRecord,
	type WinterPresentationBundle,
} from "./decode-winter-presentation-record";
import type { WinterPresentationSourceLoader } from "./winter-presentation-source";
import type { HostTransport } from "../host/host-transport";
import { asHostBinary } from "../host/binary-response";

/** Host adapter and runtime-scoped lazy cache for the region's winter presentation bundle. */
export class WinterPresentationHostSource implements WinterPresentationSourceLoader {
	readonly #transport: HostTransport;
	#loaded: Promise<WinterPresentationBundle> | null = null;

	constructor(transport: HostTransport) {
		this.#transport = transport;
	}

	/** Load once on first winter activation; failed attempts clear cache so retries can succeed. */
	loadWinterPresentationSource(): Promise<WinterPresentationBundle> {
		if (this.#loaded === null) {
			const request = this.#loadFromHost().catch((error: unknown) => {
				if (this.#loaded === request) {
					this.#loaded = null;
				}
				throw error;
			});
			this.#loaded = request;
		}
		return this.#loaded;
	}

	/** Clear the frontend cache with the presentation owner that owned it. */
	destroy(): void {
		this.#loaded = null;
	}

	async #loadFromHost(): Promise<WinterPresentationBundle> {
		const response = await this.#transport.invoke(
			"load_winter_presentation_source",
		);
		return decodeWinterPresentationRecord(
			asHostBinary(response, "Winter presentation host command"),
		);
	}
}
