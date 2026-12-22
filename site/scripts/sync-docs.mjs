#!/usr/bin/env node
// Copy the repository-root docs/*.mdx pages into Starlight's content tree.
// The copies are byte-identical; relative links are rewritten at build time
// by the remark plugin in astro.config.mjs.
import { cp, mkdir, readdir, rm } from 'node:fs/promises';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const siteRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const repoRoot = resolve(siteRoot, '..');
const docsSource = join(repoRoot, 'docs');
const contentDocs = join(siteRoot, 'src/content/docs');
const schemasSource = join(repoRoot, 'schemas');
const publicSchemas = join(siteRoot, 'public/schemas');
const examplesSource = join(repoRoot, 'docs/examples');
const publicExamples = join(siteRoot, 'public/examples');

const pages = [
  'installation.mdx',
  'quickstart.mdx',
  'walkthrough.mdx',
  'nasca-and-vimanam.mdx',
  'nexus-fireworks-ai.mdx',
  'why-nasca.mdx',
  'contract-generation-approaches.mdx',
  'setup-guides.mdx',
  'evidence-and-citations.mdx',
  'adapters.mdx',
  'framework-support.mdx',
  'probing.mdx',
  'porting.mdx',
  'cli-and-mcp.mdx',
  'nasca-hearts-lean.mdx',
  'trust-model.mdx',
];
const benchmarks = ['index.mdx', 'kindread.mdx', 'home-assistant.mdx', 'express.mdx', 'fastapi.mdx', 'poocha.mdx', 'fal-ai.mdx', 'keystone.mdx', 'reddit-mod.mdx', 'go.mdx', 'accuracy.mdx', 'bad-drafts.mdx', 'agent-cost.mdx'];
const releaseNotes = (await readdir(join(docsSource, 'release-notes'))).filter((name) =>
  name.endsWith('.mdx'),
);

await mkdir(join(contentDocs, 'benchmarks'), { recursive: true });
await mkdir(join(contentDocs, 'release-notes'), { recursive: true });

// Remove previously generated copies (index.mdx is site-owned, not synced).
for (const name of await readdir(contentDocs)) {
  if (name.endsWith('.mdx') && name !== 'index.mdx') {
    await rm(join(contentDocs, name));
  }
}
for (const dir of ['benchmarks', 'release-notes']) {
  for (const name of await readdir(join(contentDocs, dir))) {
    await rm(join(contentDocs, dir, name), { recursive: true, force: true });
  }
}

for (const name of pages) {
  await cp(join(docsSource, name), join(contentDocs, name));
}
for (const name of benchmarks) {
  await cp(join(docsSource, 'benchmarks', name), join(contentDocs, 'benchmarks', name));
}
for (const name of releaseNotes) {
  await cp(join(docsSource, 'release-notes', name), join(contentDocs, 'release-notes', name));
}

// Publish the evidence.json JSON Schemas at stable URLs under
// https://vimanam.dev/nasca/schemas/ (site public assets keep the /nasca base).
await rm(publicSchemas, { recursive: true, force: true });
await mkdir(publicSchemas, { recursive: true });
const schemas = (await readdir(schemasSource)).filter((name) => name.endsWith('.json'));
for (const name of schemas) {
  await cp(join(schemasSource, name), join(publicSchemas, name));
}

// Publish the captured example outputs at stable download URLs under
// https://vimanam.dev/nasca/examples/ (site public assets keep the /nasca
// base). docs/examples/ stays the single committed source.
await rm(publicExamples, { recursive: true, force: true });
await cp(examplesSource, publicExamples, { recursive: true });

console.log(
  `synced ${pages.length} docs pages, ${benchmarks.length} benchmark pages, ${releaseNotes.length} release notes, ${schemas.length} schema documents, and docs/examples/`,
);
