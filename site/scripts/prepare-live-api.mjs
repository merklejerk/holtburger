import { readFile, mkdir } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import GithubSlugger from 'github-slugger';
import { writeIfChanged } from './write-if-changed.mjs';
import { commandLine, runCli } from './cli.mjs';

const REPO_ROOT = new URL('../../', import.meta.url);
const OPENAPI_PATH = new URL(
	'crates/holtburger-live-api/openapi.json',
	REPO_ROOT
);
const AGENT_GUIDE_PATH = new URL(
	'crates/holtburger-live-api/src/server/agent_guide.md',
	REPO_ROOT
);
const REPO_DOC_PATH = new URL(
	'crates/holtburger-live-api/API_REFERENCE.md',
	REPO_ROOT
);
const REPO_TYPES_PATH = new URL(
	'crates/holtburger-live-api/live-api.d.ts',
	REPO_ROOT
);
const SITE_DOC_PATH = new URL(
	'../src/content/live-api/reference.md',
	import.meta.url
);

const PRIMARY_UNIONS = new Set([
	'ApiCommand',
	'ApiPreviewRequest',
	'ApiPreviewResponse',
	'ApiEvent',
	'ApiQuery',
	'WsClientFrame',
	'WsServerFrame'
]);

const HTTP_METHODS = ['get', 'post', 'put', 'patch', 'delete'];

/** @param {string} text @param {{ svelte: boolean }} opts */
function escapeProse(text, { svelte }) {
	const parts = text.split(/(`[^`]*`)/g);
	return parts
		.map((part, index) => {
			if (index % 2 === 1) return part;
			let out = part.replaceAll('<', '&lt;').replaceAll('>', '&gt;');
			if (svelte) {
				out = out.replaceAll('{', '&#123;').replaceAll('}', '&#125;');
			}
			return out;
		})
		.join('');
}

/** @param {string | undefined} text @param {{ svelte: boolean }} opts */
function formatCell(text, opts) {
	if (!text) return '—';
	const singleLine = text.trim().replace(/\s+/g, ' ');
	return escapeProse(singleLine, opts).replaceAll('|', '\\|');
}

/** @param {string} ref */
function refName(ref) {
	const prefix = '#/components/schemas/';
	return ref.startsWith(prefix) ? ref.slice(prefix.length) : ref;
}

/**
 * Compute deterministic heading anchors for schemas (verified by check:links).
 * @param {Record<string, any>} schemas
 */
function buildSchemaAnchors(schemas) {
	/** @type {Map<string, string>} */
	const anchors = new Map();
	const slugger = new GithubSlugger();
	for (const name of Object.keys(schemas).sort()) {
		if (PRIMARY_UNIONS.has(name)) continue;
		anchors.set(name, slugger.slug(name));
	}
	return anchors;
}

/**
 * @param {any} schema
 * @param {Map<string, string>} schemaAnchors
 * @param {{ svelte: boolean }} opts
 * @returns {string}
 */
function renderType(schema, schemaAnchors, opts) {
	if (!schema || typeof schema !== 'object') return '`any`';
	if (typeof schema.$ref === 'string') {
		const name = refName(schema.$ref);
		const anchor = schemaAnchors.get(name);
		if (anchor) return `[\`${name}\`](#${anchor})`;
		if (name === 'ApiCommand') return '[`ApiCommand`](#commands)';
		if (name === 'ApiPreviewRequest' || name === 'ApiPreviewResponse') {
			return `[\`${name}\`](#previews)`;
		}
		if (name === 'ApiEvent') return '[`ApiEvent`](#events)';
		if (name === 'ApiQuery') return '[`ApiQuery`](#websocket-queries)';
		if (name === 'WsClientFrame' || name === 'WsServerFrame') {
			return `[\`${name}\`](#websocket-protocol)`;
		}
		return `\`${name}\``;
	}
	if (schema.const !== undefined) {
		return `\`${JSON.stringify(schema.const)}\``;
	}
	if (Array.isArray(schema.enum)) {
		return schema.enum
			.map((/** @type {unknown} */ v) => `\`${JSON.stringify(v)}\``)
			.join(' \\| ');
	}
	if (Array.isArray(schema.allOf) && schema.allOf.length === 1) {
		return renderType(schema.allOf[0], schemaAnchors, opts);
	}
	if (Array.isArray(schema.anyOf) || Array.isArray(schema.oneOf)) {
		/** @type {any[]} */
		const variants = schema.anyOf ?? schema.oneOf;
		const nonNull = variants.filter((v) => v?.type !== 'null');
		const nullable = nonNull.length !== variants.length;
		if (nonNull.length === 1) {
			const inner = renderType(nonNull[0], schemaAnchors, opts);
			return nullable ? `${inner} \\| \`null\`` : inner;
		}
		const rendered = nonNull
			.slice(0, 4)
			.map((v) => renderType(v, schemaAnchors, opts));
		if (nonNull.length > 4) rendered.push(`… (${nonNull.length} variants)`);
		if (nullable) rendered.push('`null`');
		return rendered.join(' \\| ');
	}
	if (Array.isArray(schema.type)) {
		/** @type {string[]} */
		const types = schema.type;
		const nonNull = types.filter((t) => t !== 'null');
		const nullable = nonNull.length !== types.length;
		const base =
			nonNull.length === 1
				? renderType({ ...schema, type: nonNull[0] }, schemaAnchors, opts)
				: nonNull.map((t) => `\`${t}\``).join(' \\| ');
		return nullable ? `${base} \\| \`null\`` : base;
	}
	if (schema.type === 'array') {
		const tupleItems = Array.isArray(schema.prefixItems)
			? schema.prefixItems
			: Array.isArray(schema.items)
				? schema.items
				: null;
		if (tupleItems) {
			const tuple = tupleItems
				.map((/** @type {any} */ item) => renderType(item, schemaAnchors, opts))
				.join(', ');
			return `\\[${tuple}\\]`;
		}
		if (schema.items) {
			return `${renderType(schema.items, schemaAnchors, opts)}[]`;
		}
		return '`array`';
	}
	if (schema.type === 'object') {
		if (
			schema.additionalProperties &&
			typeof schema.additionalProperties === 'object'
		) {
			return `map of ${renderType(schema.additionalProperties, schemaAnchors, opts)}`;
		}
		return '`object`';
	}
	if (typeof schema.type === 'string') {
		return schema.format
			? `\`${schema.type}\` (${schema.format})`
			: `\`${schema.type}\``;
	}
	return '`any`';
}

/**
 * Extract the discriminant tag value (`kind` or `type`) from a tagged union variant.
 * @param {any} variant
 * @param {string} tagField
 */
function extractTag(variant, tagField) {
	const prop = variant?.properties?.[tagField];
	if (!prop) return null;
	if (typeof prop.const === 'string') return prop.const;
	if (Array.isArray(prop.enum) && typeof prop.enum[0] === 'string') {
		return prop.enum[0];
	}
	return null;
}

/**
 * Render an object's properties table (excluding an optional discriminant tag field).
 * @param {any} schema
 * @param {Map<string, string>} schemaAnchors
 * @param {{ svelte: boolean }} opts
 * @param {string | null} [skipField]
 */
function renderPropertiesTable(schema, schemaAnchors, opts, skipField = null) {
	const props = schema?.properties;
	if (!props || typeof props !== 'object') return '';
	const required = new Set(
		Array.isArray(schema.required) ? schema.required : []
	);
	const keys = Object.keys(props)
		.filter((k) => k !== skipField)
		.sort();
	if (keys.length === 0) return '';

	const rows = [
		'| Field | Type | Required | Description |',
		'| ----- | ---- | -------- | ----------- |'
	];
	for (const key of keys) {
		const prop = props[key];
		const typeStr = renderType(prop, schemaAnchors, opts);
		const reqStr = required.has(key) ? 'Yes' : 'No';
		let desc = prop?.description ?? '';
		if (prop?.default !== undefined) {
			const defStr = `\`${JSON.stringify(prop.default)}\``;
			desc = desc ? `${desc} (default ${defStr})` : `Default ${defStr}`;
		}
		rows.push(
			`| \`${key}\` | ${typeStr} | ${reqStr} | ${formatCell(desc, opts)} |`
		);
	}
	return rows.join('\n');
}

/**
 * Render a tagged union (`oneOf` / `anyOf`) into a summary table plus detailed variant blocks.
 * @param {any[]} variants
 * @param {string} tagField
 * @param {Map<string, string>} schemaAnchors
 * @param {{ svelte: boolean }} opts
 */
function renderTaggedUnion(variants, tagField, schemaAnchors, opts) {
	const out = [];
	for (const variant of variants) {
		const tag = extractTag(variant, tagField);
		const title = tag ? `\`${tag}\`` : (variant.title ?? 'Variant');
		out.push(`### ${title}`);
		if (variant.description) {
			out.push('');
			out.push(escapeProse(variant.description.trim(), opts));
		}
		const table = renderPropertiesTable(variant, schemaAnchors, opts, tagField);
		if (table) {
			out.push('');
			out.push(table);
		} else {
			out.push('');
			out.push(`No additional fields beyond \`${tagField}: "${tag ?? ''}"\`.`);
		}
		out.push('');
	}
	return out.join('\n').trimEnd();
}

/**
 * Render WebSocket client or server frame union variants under a subsection heading.
 * @param {string} heading
 * @param {any[]} frames
 * @param {Map<string, string>} schemaAnchors
 * @param {{ svelte: boolean }} opts
 */
function renderWsFrames(heading, frames, schemaAnchors, opts) {
	const body = frames
		.map((v) => {
			const tagField = extractTag(v, 'kind') ? 'kind' : 'type';
			const tag = extractTag(v, tagField);
			const desc = v.description ? ` — ${formatCell(v.description, opts)}` : '';
			const table = renderPropertiesTable(v, schemaAnchors, opts, tagField);
			return `#### \`${tag ?? 'frame'}\`${desc}\n\n${table || 'No additional fields.'}`;
		})
		.join('\n\n');
	return `${heading}\n\n${body}`;
}

/**
 * Shift headings in agent_guide.md down by one level so `##` becomes `###`.
 * @param {string} guide
 * @param {{ svelte: boolean }} opts
 */
function embedAgentGuide(guide, opts) {
	return guide
		.trim()
		.split('\n')
		.map((line) => {
			if (line.startsWith('## ')) return `### ${line.slice(3)}`;
			if (line.startsWith('### ')) return `#### ${line.slice(4)}`;
			return escapeProse(line, opts);
		})
		.join('\n');
}

/**
 * @param {any} spec
 * @param {string} agentGuide
 * @param {{ mode: 'site' | 'repo' }} options
 */
export function renderLiveApiReference(spec, agentGuide, { mode }) {
	const svelte = mode === 'site';
	const opts = { svelte };
	const schemas = spec.components?.schemas ?? {};
	const schemaAnchors = buildSchemaAnchors(schemas);
	const version = spec.info?.version ?? '1.0';

	/** @type {string[]} */
	const lines = [];

	if (mode === 'site') {
		lines.push(
			'---',
			"title: 'Live API reference'",
			"description: 'Complete REST, WebSocket, command, preview, event, and schema reference generated from the OpenAPI 3.1 contract.'",
			"section: 'Automation & API'",
			'presentation: reference',
			'---',
			''
		);
	} else {
		lines.push(
			'<!-- Generated from crates/holtburger-live-api/openapi.json and src/server/agent_guide.md. Do not edit by hand; run `npm run generate:live-api-docs`. -->',
			'',
			'# Holtburger Live API Reference',
			''
		);
	}

	const openApiLink =
		mode === 'site'
			? '[Download `openapi.json`](/holtburger/assets/live-api/openapi.json) · [Download `live-api.d.ts`](/holtburger/assets/live-api/live-api.d.ts)'
			: '[`openapi.json`](./openapi.json) · [`live-api.d.ts`](./live-api.d.ts)';
	const overviewLink =
		mode === 'site'
			? '[Live API & AI agents guide](/holtburger/live-api/)'
			: '[crate architecture](./ARCHITECTURE.md)';

	lines.push(
		`Generated from the authoritative OpenAPI 3.1 contract (**API v${version}**). For setup, \`/api\` chat controls, and AI agent onboarding, see the ${overviewLink}. Machine-readable schema: ${openApiLink}.`,
		'',
		'## Mental model and interaction rhythm',
		'',
		embedAgentGuide(agentGuide, opts),
		''
	);

	// --- Endpoints ---
	lines.push('## Endpoints', '');
	lines.push('| Method | Path | Summary |', '| ------ | ---- | ------- |');
	const sortedPaths = Object.keys(spec.paths ?? {}).sort();
	/** @type {Array<{ method: string, path: string, op: any }>} */
	const operations = [];
	for (const path of sortedPaths) {
		const item = spec.paths[path];
		for (const method of HTTP_METHODS) {
			if (item[method]) {
				const op = item[method];
				operations.push({ method: method.toUpperCase(), path, op });
				lines.push(
					`| \`${method.toUpperCase()}\` | \`${path}\` | ${formatCell(op.summary ?? op.description, opts)} |`
				);
			}
		}
	}
	lines.push('');

	for (const { method, path, op } of operations) {
		lines.push(`### \`${method} ${path}\``);
		const summary = op.summary?.trim();
		const desc = op.description?.trim();
		if (summary || desc) {
			lines.push('');
			if (summary && desc && desc !== summary) {
				lines.push(
					`**${escapeProse(summary, opts)}.** ${escapeProse(desc, opts)}`
				);
			} else {
				lines.push(escapeProse(desc ?? summary, opts));
			}
		}
		if (Array.isArray(op.parameters) && op.parameters.length > 0) {
			lines.push(
				'',
				'| Parameter | In | Type | Required | Description |',
				'| --------- | -- | ---- | -------- | ----------- |'
			);
			for (const param of op.parameters) {
				lines.push(
					`| \`${param.name}\` | \`${param.in}\` | ${renderType(param.schema, schemaAnchors, opts)} | ${param.required ? 'Yes' : 'No'} | ${formatCell(param.description, opts)} |`
				);
			}
		}
		const reqJson = op.requestBody?.content?.['application/json']?.schema;
		if (reqJson) {
			lines.push(
				'',
				`**Request body:** ${renderType(reqJson, schemaAnchors, opts)}`
			);
		}
		const responses = op.responses ?? {};
		const respCodes = Object.keys(responses).sort();
		if (respCodes.length > 0) {
			const respParts = [];
			for (const code of respCodes) {
				const r = responses[code];
				const jsonSchema = r?.content?.['application/json']?.schema;
				const contentTypes = r?.content ? Object.keys(r.content) : [];
				if (jsonSchema) {
					respParts.push(
						`\`${code}\` → ${renderType(jsonSchema, schemaAnchors, opts)}`
					);
				} else if (contentTypes.length > 0) {
					respParts.push(`\`${code}\` → \`${contentTypes.join(', ')}\``);
				} else if (r?.description) {
					respParts.push(`\`${code}\` — ${formatCell(r.description, opts)}`);
				}
			}
			if (respParts.length > 0) {
				lines.push('', `**Responses:** ${respParts.join('; ')}`);
			}
		}
		lines.push('');
	}

	// --- Commands ---
	const apiCommand = schemas.ApiCommand;
	if (Array.isArray(apiCommand?.oneOf)) {
		lines.push(
			'## Commands',
			'',
			'All mutating actions are submitted to `POST /v1/command` wrapped in `{"command": { "kind": "...", ... }, "wait": ...}` (or sent over `WS /v1/ws` as a `command` frame).',
			'',
			renderTaggedUnion(apiCommand.oneOf, 'kind', schemaAnchors, opts),
			''
		);
	}

	// --- Previews ---
	const previewReq = schemas.ApiPreviewRequest;
	const previewResp = schemas.ApiPreviewResponse;
	if (Array.isArray(previewReq?.oneOf)) {
		lines.push(
			'## Previews',
			'',
			'Dry-run checks submitted to `POST /v1/preview` without mutating world state or sending packets.',
			'',
			renderTaggedUnion(previewReq.oneOf, 'kind', schemaAnchors, opts),
			''
		);
	}
	if (Array.isArray(previewResp?.oneOf ?? previewResp?.anyOf)) {
		/** @type {any[]} */
		const respVariants = previewResp.oneOf ?? previewResp.anyOf;
		const isTagged = respVariants.every((v) => extractTag(v, 'kind') !== null);
		if (isTagged) {
			lines.push(
				'### Preview response shapes (`ApiPreviewResponse`)',
				'',
				'Every preview response is discriminated by `"kind"` matching its request kind.',
				'',
				...respVariants.map((v) => {
					const tag = extractTag(v, 'kind');
					const refPart =
						Array.isArray(v.allOf) && v.allOf.length > 0
							? v.allOf
									.map((/** @type {any} */ s) =>
										renderType(s, schemaAnchors, opts)
									)
									.join(' & ')
							: '';
					const table = renderPropertiesTable(v, schemaAnchors, opts, 'kind');
					const body = [
						refPart
							? `Fields from ${refPart} alongside \`kind: "${tag}"\`.`
							: '',
						table
					]
						.filter(Boolean)
						.join('\n\n');
					return `#### \`${tag}\`\n\n${body || `No additional fields beyond \`kind: "${tag}"\`.`}`;
				}),
				''
			);
		} else {
			lines.push(
				'### Preview response shapes (`ApiPreviewResponse`)',
				'',
				respVariants
					.map((v) => `- ${renderType(v, schemaAnchors, opts)}`)
					.join('\n'),
				''
			);
		}
	}

	// --- Events ---
	const apiEvent = schemas.ApiEvent;
	if (Array.isArray(apiEvent?.oneOf)) {
		lines.push(
			'## Events',
			'',
			'Delivered in order via `GET /v1/events?since=<seq>&waitMs=<ms>` or subscribed over `WS /v1/ws`.',
			''
		);
		const topics = schemas.ApiEventTopic?.enum;
		if (Array.isArray(topics)) {
			lines.push(
				`**Event topics (\`ApiEventTopic\`):** ${topics.map((t) => `\`${t}\``).join(', ')}`,
				''
			);
		}
		lines.push(
			renderTaggedUnion(apiEvent.oneOf, 'kind', schemaAnchors, opts),
			''
		);
	}

	// --- WebSocket protocol ---
	const wsClient = schemas.WsClientFrame;
	const wsServer = schemas.WsServerFrame;
	const apiQuery = schemas.ApiQuery;
	lines.push(
		'## WebSocket protocol',
		'',
		'Connect to `WS /v1/ws` to subscribe to event topics, multiplex queries and commands, and receive optional throttled motion frames.',
		''
	);
	if (Array.isArray(wsClient?.oneOf)) {
		lines.push(
			renderWsFrames(
				'### Client frames (`WsClientFrame`)',
				wsClient.oneOf,
				schemaAnchors,
				opts
			),
			''
		);
	}
	if (Array.isArray(wsServer?.oneOf)) {
		lines.push(
			renderWsFrames(
				'### Server frames (`WsServerFrame`)',
				wsServer.oneOf,
				schemaAnchors,
				opts
			),
			''
		);
	}
	if (Array.isArray(apiQuery?.oneOf)) {
		lines.push(
			'## WebSocket queries',
			'',
			'Query kinds accepted inside a WebSocket `query` frame (`ApiQuery`):',
			'',
			renderTaggedUnion(apiQuery.oneOf, 'kind', schemaAnchors, opts),
			''
		);
	}

	// --- Data Schemas ---
	lines.push('## Schemas', '');
	for (const name of Object.keys(schemas).sort()) {
		if (PRIMARY_UNIONS.has(name)) continue;
		const schema = schemas[name];
		lines.push(`### ${name}`);
		if (schema.description) {
			lines.push('', escapeProse(schema.description.trim(), opts));
		}
		if (Array.isArray(schema.enum)) {
			/** @type {unknown[]} */
			const values = schema.enum;
			lines.push(
				'',
				`**Values:** ${values.map((v) => `\`${JSON.stringify(v)}\``).join(', ')}`
			);
		} else if (Array.isArray(schema.oneOf) || Array.isArray(schema.anyOf)) {
			const commonTable = renderPropertiesTable(schema, schemaAnchors, opts);
			if (commonTable) {
				lines.push('', commonTable);
			}
			const variants = schema.oneOf ?? schema.anyOf;
			lines.push('');
			for (const v of variants) {
				const tag = extractTag(v, 'kind') ?? extractTag(v, 'type');
				if (tag) {
					const desc = v.description
						? `: ${formatCell(v.description, opts)}`
						: '';
					lines.push(`- \`${tag}\`${desc}`);
					const props = v.properties
						? Object.keys(v.properties)
								.filter((k) => k !== 'kind' && k !== 'type')
								.sort()
						: [];
					if (props.length > 0) {
						const fields = props
							.map(
								(k) =>
									`\`${k}\`: ${renderType(v.properties[k], schemaAnchors, opts)}`
							)
							.join(', ');
						lines.push(`  Fields: ${fields}`);
					}
				} else if (v.const !== undefined) {
					const desc = v.description
						? ` — ${formatCell(v.description, opts)}`
						: '';
					lines.push(`- \`${JSON.stringify(v.const)}\`${desc}`);
				} else {
					lines.push(`- ${renderType(v, schemaAnchors, opts)}`);
				}
			}
		} else {
			const table = renderPropertiesTable(schema, schemaAnchors, opts);
			if (table) {
				lines.push('', table);
			} else {
				lines.push('', `**Type:** ${renderType(schema, schemaAnchors, opts)}`);
			}
		}
		lines.push('');
	}

	return `${lines.join('\n').trimEnd()}\n`;
}

/**
 * Format a TypeScript property name (quoting non-identifier keys).
 * @param {string} key
 */
function formatTsPropKey(key) {
	return /^[A-Za-z_$][A-Za-z0-9_$]*$/.test(key) ? key : JSON.stringify(key);
}

/**
 * Format a single-line JSDoc comment when description text is present.
 * @param {string | undefined} desc
 * @param {string} indent
 */
function formatTsDoc(desc, indent) {
	if (!desc || !desc.trim()) return '';
	const clean = desc.trim().replaceAll('*/', '* /').replace(/\s+/g, ' ');
	return `${indent}/** ${clean} */\n`;
}

/**
 * Render an OpenAPI 3.1 / JSON Schema 2020-12 node into a TypeScript type expression.
 * @param {any} schema
 * @param {number} depth
 * @returns {string}
 */
function renderTsType(schema, depth = 0) {
	if (schema === true || schema === undefined || schema === null) {
		return 'unknown';
	}
	if (schema === false) return 'never';
	if (typeof schema !== 'object') return 'unknown';

	if (typeof schema.$ref === 'string') {
		const refType = refName(schema.$ref);
		if (
			schema.properties &&
			typeof schema.properties === 'object' &&
			Object.keys(schema.properties).length > 0
		) {
			const rest = { ...schema };
			delete rest.$ref;
			return `${renderTsType(rest, depth)} & ${refType}`;
		}
		return refType;
	}
	if (schema.const !== undefined) {
		return JSON.stringify(schema.const);
	}
	if (Array.isArray(schema.enum)) {
		return schema.enum
			.map((/** @type {unknown} */ v) => JSON.stringify(v))
			.join(' | ');
	}
	if (Array.isArray(schema.allOf)) {
		/** @type {string[]} */
		const parts = schema.allOf.map((/** @type {any} */ s) =>
			renderTsType(s, depth)
		);
		if (
			schema.properties &&
			typeof schema.properties === 'object' &&
			Object.keys(schema.properties).length > 0
		) {
			const rest = { ...schema };
			delete rest.allOf;
			parts.unshift(renderTsType(rest, depth));
		}
		return parts.length === 1
			? parts[0]
			: parts.map((p) => (p.includes(' | ') ? `(${p})` : p)).join(' & ');
	}
	if (Array.isArray(schema.oneOf) || Array.isArray(schema.anyOf)) {
		/** @type {any[]} */
		const variants = schema.oneOf ?? schema.anyOf;
		const rendered = variants.map((v) => renderTsType(v, depth));
		const unique = [...new Set(rendered)];
		const union = unique.join(' | ');
		if (
			schema.properties &&
			typeof schema.properties === 'object' &&
			Object.keys(schema.properties).length > 0
		) {
			const rest = { ...schema };
			delete rest.oneOf;
			delete rest.anyOf;
			const base = renderTsType(rest, depth);
			const unionPart = unique.length > 1 ? `(${union})` : union;
			return `${base} & ${unionPart}`;
		}
		return union;
	}
	if (Array.isArray(schema.type)) {
		/** @type {string[]} */
		const types = schema.type;
		const nonNull = types.filter((t) => t !== 'null');
		const nullable = nonNull.length !== types.length;
		const parts = nonNull.map((t) =>
			renderTsType({ ...schema, type: t }, depth)
		);
		if (nullable) parts.push('null');
		return [...new Set(parts)].join(' | ');
	}
	if (schema.type === 'null') return 'null';
	if (schema.type === 'boolean') return 'boolean';
	if (schema.type === 'integer' || schema.type === 'number') return 'number';
	if (schema.type === 'string') return 'string';
	if (schema.type === 'array') {
		const tupleItems = Array.isArray(schema.prefixItems)
			? schema.prefixItems
			: Array.isArray(schema.items)
				? schema.items
				: null;
		if (tupleItems) {
			const tuple = tupleItems
				.map((/** @type {any} */ item) => renderTsType(item, depth))
				.join(', ');
			return `[${tuple}]`;
		}
		if (schema.items) {
			const inner = renderTsType(schema.items, depth);
			const needsParens = inner.includes(' | ') || inner.includes(' & ');
			return needsParens ? `(${inner})[]` : `${inner}[]`;
		}
		return 'unknown[]';
	}
	if (schema.type === 'object' || schema.properties) {
		const props = schema.properties;
		if (props && typeof props === 'object' && Object.keys(props).length > 0) {
			const required = new Set(
				Array.isArray(schema.required) ? schema.required : []
			);
			const pad = '\t'.repeat(depth + 1);
			const closePad = '\t'.repeat(depth);
			const lines = ['{'];
			for (const key of Object.keys(props).sort()) {
				const prop = props[key];
				const doc = formatTsDoc(prop?.description, pad);
				const opt = required.has(key) ? '' : '?';
				const tsType = renderTsType(prop, depth + 1);
				lines.push(`${doc}${pad}${formatTsPropKey(key)}${opt}: ${tsType};`);
			}
			lines.push(`${closePad}}`);
			return lines.join('\n');
		}
		if (
			schema.additionalProperties &&
			typeof schema.additionalProperties === 'object'
		) {
			return `Record<string, ${renderTsType(schema.additionalProperties, depth)}>`;
		}
		return 'Record<string, unknown>';
	}
	return 'unknown';
}

/**
 * Render deterministic TypeScript declarations (`live-api.d.ts`) from OpenAPI 3.1 `components.schemas`.
 * @param {any} spec
 */
export function renderLiveApiTypes(spec) {
	const schemas = spec.components?.schemas ?? {};
	const version = spec.info?.version ?? '1.0';
	const lines = [
		'/*',
		` * Generated from crates/holtburger-live-api/openapi.json (API v${version}).`,
		' * Do not edit by hand; run `npm run generate:live-api-docs`.',
		' */',
		''
	];

	for (const name of Object.keys(schemas).sort()) {
		const schema = schemas[name];
		const doc = formatTsDoc(schema?.description, '');
		if (
			schema &&
			typeof schema === 'object' &&
			schema.type === 'object' &&
			schema.properties &&
			!schema.oneOf &&
			!schema.anyOf &&
			!schema.allOf &&
			!schema.enum
		) {
			const body = renderTsType(schema, 0);
			lines.push(`${doc}export interface ${name} ${body}`, '');
		} else {
			const tsType = renderTsType(schema, 0);
			lines.push(`${doc}export type ${name} = ${tsType};`, '');
		}
	}

	return `${lines.join('\n').trimEnd()}\n`;
}

async function loadLiveApiInputs() {
	const [specRaw, agentGuide] = await Promise.all([
		readFile(OPENAPI_PATH, 'utf8'),
		readFile(AGENT_GUIDE_PATH, 'utf8')
	]);
	return { spec: JSON.parse(specRaw), agentGuide };
}

/** Generate the gitignored website Live API reference page from the checked-in OpenAPI spec. */
export async function prepareLiveApiReference() {
	const { spec, agentGuide } = await loadLiveApiInputs();
	const siteMarkdown = renderLiveApiReference(spec, agentGuide, {
		mode: 'site'
	});
	await mkdir(new URL('.', SITE_DOC_PATH), { recursive: true });
	await writeIfChanged(SITE_DOC_PATH, siteMarkdown);
}

/** Generate or verify the checked-in repo Markdown reference (`API_REFERENCE.md`) and TypeScript types (`live-api.d.ts`). */
export async function syncRepoLiveApiReference({ check = false } = {}) {
	const { spec, agentGuide } = await loadLiveApiInputs();
	const expectedDoc = renderLiveApiReference(spec, agentGuide, {
		mode: 'repo'
	});
	const expectedTypes = renderLiveApiTypes(spec);
	const artifacts = [
		{
			path: REPO_DOC_PATH,
			label: 'crates/holtburger-live-api/API_REFERENCE.md',
			expected: expectedDoc
		},
		{
			path: REPO_TYPES_PATH,
			label: 'crates/holtburger-live-api/live-api.d.ts',
			expected: expectedTypes
		}
	];
	if (check) {
		for (const artifact of artifacts) {
			let actual = '';
			try {
				actual = await readFile(artifact.path, 'utf8');
			} catch {
				throw new Error(
					`Missing ${artifact.label}; run \`npm run generate:live-api-docs\``
				);
			}
			if (actual !== artifact.expected) {
				throw new Error(
					`${artifact.label} is out of date; run \`npm run generate:live-api-docs\``
				);
			}
		}
		return;
	}
	for (const artifact of artifacts) {
		await writeIfChanged(artifact.path, artifact.expected);
	}
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
	await runCli(
		commandLine('node site/scripts/prepare-live-api.mjs --').command(
			'$0',
			'Generate or check Live API reference documentation from openapi.json',
			{
				'write-repo-doc': {
					type: 'boolean',
					default: false,
					describe: 'Write crates/holtburger-live-api/API_REFERENCE.md'
				},
				'check-repo-doc': {
					type: 'boolean',
					default: false,
					describe:
						'Verify crates/holtburger-live-api/API_REFERENCE.md matches openapi.json'
				},
				site: {
					type: 'boolean',
					default: false,
					describe: 'Generate site/src/content/live-api/reference.md'
				}
			},
			async (argv) => {
				if (argv.checkRepoDoc) {
					await syncRepoLiveApiReference({ check: true });
					console.log('Verified crates/holtburger-live-api/API_REFERENCE.md');
				}
				if (argv.writeRepoDoc) {
					await syncRepoLiveApiReference({ check: false });
					console.log('Wrote crates/holtburger-live-api/API_REFERENCE.md');
				}
				if (argv.site || (!argv.writeRepoDoc && !argv.checkRepoDoc)) {
					await prepareLiveApiReference();
					console.log('Prepared site/src/content/live-api/reference.md');
				}
			}
		)
	);
}
