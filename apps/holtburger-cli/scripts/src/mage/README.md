# Mage Script Package

This package contains the TypeScript source for the `mage` TUI script.

- Source lives in `src/index.ts`
- The build emits `../../mage.js`, which lands in `apps/holtburger-cli/scripts/mage.js`
- `tsconfig.json` includes the shared `crates/holtburger-scripting/holtburger.d.ts` directly for local typing and editor support
- Spell metadata is classified live at runtime from `HB.spells()`
- Creature damage weaknesses are loaded from `creature-weaknesses.json` in the resolved CLI content directory (or a personal override in the user's scripts directory) via `HB.loadData("creature-weaknesses.json")`
- `npm run lint` checks the package with ESLint
- `npm run format` rewrites the package with Prettier
- `npm run build` type-checks first, then bundles directly with esbuild
- `npm run watch` keeps rebuilding on source changes

The script also reads local user preferences from `.config/mage.config.json`. The supported settings are `preferredSpells` and `bannedSpells`, ordered lists of spell IDs or spell key names. Preferred spells are ranked ahead of other valid candidates, and banned spells are removed from the runtime spell database before spell selection runs.

From the repository root:

```sh
cd apps/holtburger-cli/scripts/src/mage
npm ci
npm run build
npm test
```

This nested compiler belongs to the Cargo TUI package. Its dependencies and lockfile
stay local; repository-root npm commands do not build or test mage. CI validates it
when checking the TUI. The JavaScript export remains checked in so normal Cargo
builds and release packaging do not require Node or npm for script compilation.
