<figure class="overlay-diagram">
	<svg
		viewBox="0 0 420 332"
		role="img"
		aria-labelledby="overlay-flow-title overlay-flow-desc"
		xmlns="http://www.w3.org/2000/svg"
	>
		<title id="overlay-flow-title">AC Asset Overlay v1 flow</title>
		<desc id="overlay-flow-desc">
			Servers host manifest.json and ZIP delta packs over HTTP. Clients verify
			and cache each pack by SHA-256, then layer those packs on top of the
			user's untouched base DATs at runtime.
		</desc>

		<defs>
			<marker
				id="overlay-arrow"
				viewBox="0 0 10 10"
				refX="8.5"
				refY="5"
				markerWidth="7"
				markerHeight="7"
				orient="auto-start-reverse"
			>
				<path d="M 0 1.2 L 9 5 L 0 8.8 z" fill="var(--accent)" />
			</marker>
		</defs>

		<!-- 1. Server -->
		<g>
			<rect
				x="16"
				y="10"
				width="388"
				height="72"
				rx="6"
				fill="var(--paper-inset)"
				stroke="var(--line)"
				stroke-width="1.25"
			/>
			<text x="210" y="34" text-anchor="middle" class="step-title"
				>1. Server Host</text
			>
			<text x="210" y="55" text-anchor="middle" class="step-mono">
				manifest.json + packs/*.zip
			</text>
			<text x="210" y="72" text-anchor="middle" class="step-sub"
				>Static HTTP / CDN</text
			>
		</g>

		<!-- Arrow 1 -> 2 -->
		<g>
			<line
				x1="210"
				y1="82"
				x2="210"
				y2="112"
				stroke="var(--accent)"
				stroke-width="1.75"
				marker-end="url(#overlay-arrow)"
			/>
			<text x="224" y="101" text-anchor="start" class="edge-label">HTTP(S)</text
			>
		</g>

		<!-- 2. Client Cache -->
		<g>
			<rect
				x="16"
				y="116"
				width="388"
				height="72"
				rx="6"
				fill="var(--paper-inset)"
				stroke="var(--line)"
				stroke-width="1.25"
			/>
			<text x="210" y="140" text-anchor="middle" class="step-title"
				>2. Client Cache</text
			>
			<text x="210" y="160" text-anchor="middle" class="step-body">
				Fetch missing packs · verify size &amp; sha256
			</text>
			<text x="210" y="178" text-anchor="middle" class="step-sub"
				>Cached once per hash</text
			>
		</g>

		<!-- Arrow 2 -> 3 -->
		<g>
			<line
				x1="210"
				y1="188"
				x2="210"
				y2="218"
				stroke="var(--accent)"
				stroke-width="1.75"
				marker-end="url(#overlay-arrow)"
			/>
			<text x="224" y="207" text-anchor="start" class="edge-label">Layer</text>
		</g>

		<!-- 3. Runtime Lookup -->
		<g>
			<rect
				x="16"
				y="222"
				width="388"
				height="100"
				rx="6"
				fill="var(--paper-inset)"
				stroke="var(--line)"
				stroke-width="1.25"
			/>
			<text x="210" y="245" text-anchor="middle" class="step-title"
				>3. Runtime Lookup</text
			>

			<rect
				x="36"
				y="255"
				width="348"
				height="26"
				rx="4"
				fill="var(--paper)"
				stroke="var(--accent)"
				stroke-width="1.25"
			/>
			<text x="210" y="272" text-anchor="middle" class="layer-top">
				Overlay packs (newest first)
			</text>

			<rect
				x="36"
				y="287"
				width="348"
				height="26"
				rx="4"
				fill="var(--paper)"
				stroke="var(--muted)"
				stroke-width="1.1"
				stroke-dasharray="4 3"
			/>
			<text x="210" y="304" text-anchor="middle" class="layer-base"
				>Base DATs (untouched)</text
			>
		</g>
	</svg>
</figure>

<style>
	.overlay-diagram {
		margin: 1.5rem auto 2rem;
		max-width: 28rem;
	}
	.overlay-diagram svg {
		display: block;
		width: 100%;
		height: auto;
	}
	.step-title {
		font-family: Arimo, system-ui, sans-serif;
		font-size: 13.5px;
		font-weight: 700;
		fill: var(--accent);
	}
	.step-body {
		font-family: Arimo, system-ui, sans-serif;
		font-size: 12.5px;
		fill: var(--ink);
	}
	.step-mono {
		font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
		font-size: 12px;
		fill: var(--ink);
	}
	.step-sub {
		font-family: Gelasio, Georgia, serif;
		font-style: italic;
		font-size: 11.5px;
		fill: var(--muted);
	}
	.edge-label {
		font-family: Arimo, system-ui, sans-serif;
		font-size: 11.5px;
		font-weight: 700;
		fill: var(--accent);
	}
	.layer-top {
		font-family: Arimo, system-ui, sans-serif;
		font-size: 12px;
		font-weight: 700;
		fill: var(--ink);
	}
	.layer-base {
		font-family: Arimo, system-ui, sans-serif;
		font-size: 12px;
		fill: var(--muted);
	}
</style>
