import { commandLine, runCli } from './cli.mjs';
import { writeIfChanged } from './write-if-changed.mjs';
import { mkdir, readdir, readFile } from 'node:fs/promises';
import { existsSync } from 'node:fs';
import { compile } from 'mdsvex';
import { prepareQuickstarts } from './prepare-quickstarts.mjs';
import { prepareCaptures } from './prepare-captures.mjs';
import { prepareLiveApiReference } from './prepare-live-api.mjs';
import { preparePluginApiReference } from './prepare-plugin-api.mjs';

await runCli(
	commandLine('npm run prepare:content --').command(
		'$0',
		'Prepare generated site content and page metadata',
		{},
		async () => {
			await prepareQuickstarts();
			await prepareLiveApiReference();
			await preparePluginApiReference();
			await prepareCaptures();

			// Publication supplies a verified snapshot; offline previews can explicitly have no release.
			const snapshot = new URL(
				'../static/updates/downloads.json',
				import.meta.url
			);
			const generated = new URL('../src/lib/generated/', import.meta.url);
			await mkdir(generated, { recursive: true });
			await writeIfChanged(
				new URL('release.json', generated),
				existsSync(snapshot) ? await readFile(snapshot) : 'null\n'
			);

			// Compute cold page metadata once; Markdown parsers and raw prose never ship to readers.
			const root = new URL('../src/content/', import.meta.url);
			const files = (await readdir(root, { recursive: true }))
				.map((file) => file.replaceAll('\\', '/'))
				.filter((path) => path.endsWith('.md'))
				.sort();
			const pages = [];
			for (const file of files) {
				if (
					['updates', 'assets', 'pagefind'].includes(
						file.split('/')[0].replace(/\.md$/, '')
					)
				)
					throw new Error(`Reserved publication path: ${file}`);
				const source = await readFile(new URL(file, root), 'utf8');
				const compiled = await compile(source);
				const metadata = compiled?.data?.fm;
				const title = requiredText(metadata, 'title', file);
				const description = requiredText(metadata, 'description', file);
				const section = requiredText(metadata, 'section', file);
				const presentation =
					typeof metadata === 'object' &&
					metadata !== null &&
					'presentation' in metadata
						? metadata.presentation
						: 'chapter';
				if (presentation !== 'chapter' && presentation !== 'reference')
					throw new Error(
						`${file} has unsupported presentation: ${presentation}`
					);
				pages.push({
					path: `/src/content/${file}`,
					slug: file.slice(0, -3),
					title,
					description,
					section,
					presentation
				});
			}
			await writeIfChanged(
				new URL('pages.json', generated),
				`${JSON.stringify(pages, null, 2)}\n`
			);
			console.log(`Prepared ${pages.length} guide entries`);

			/** @param {unknown} metadata @param {string} field @param {string} file */
			function requiredText(metadata, field, file) {
				if (
					typeof metadata !== 'object' ||
					metadata === null ||
					!(field in metadata)
				) {
					throw new Error(`${file} requires ${field}`);
				}
				/** @type {unknown} */
				const value = Reflect.get(metadata, field);
				if (typeof value !== 'string' || !value.trim())
					throw new Error(`${file} requires nonempty ${field}`);
				return value;
			}
		}
	)
);
