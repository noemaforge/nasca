import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';
import { unified } from '@astrojs/markdown-remark';
import { dirname, posix, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const siteRoot = dirname(fileURLToPath(import.meta.url));
const docsRoot = resolve(siteRoot, 'src/content/docs');

/**
 * Rewrite repo-relative `.mdx` / `.md` links in the synced docs copies:
 * pages that exist under docs/ map to Starlight routes (with the /nasca base);
 * repository files outside docs/ map to their GitHub source page.
 *
 * The copied MDX files themselves stay byte-identical to repo-root docs/.
 */
function rewriteRepoLinks() {
  return (tree, file) => {
    const absFile = file.path ?? file.history?.[0];
    if (!absFile) return;
    const relDocs = relative(docsRoot, resolve(absFile)).split(sep).join('/');
    if (relDocs.startsWith('..')) return;
    const sourceRepoPath = posix.join('docs', relDocs);

    const visit = (node) => {
      if (node.type === 'link' && typeof node.url === 'string') {
        const match = /^([^#?]+?\.mdx?)(?:[?#].*)?$/.exec(node.url);
        if (match && !/^[a-z][a-z0-9+.-]*:/i.test(node.url) && !node.url.startsWith('/')) {
          const hashIndex = node.url.indexOf('#');
          const hash = hashIndex >= 0 ? node.url.slice(hashIndex) : '';
          const target = posix.normalize(posix.join(posix.dirname(sourceRepoPath), match[1]));
          if (target.startsWith('docs/') && target.endsWith('.mdx')) {
            const slug = target.slice('docs/'.length).replace(/\.mdx$/, '');
            // `index.mdx` pages render at their directory route (`benchmarks/index.mdx`
            // is `/nasca/benchmarks/`), so strip a trailing `/index` segment.
            const route =
              slug === 'index'
                ? ''
                : slug.endsWith('/index')
                  ? slug.slice(0, -'/index'.length)
                  : slug;
            node.url = `/nasca/${route ? `${route}/` : ''}${hash}`;
          } else {
            node.url = `https://github.com/noemaforge/nasca/blob/main/${target}${hash}`;
          }
        }
      }
      if (Array.isArray(node.children)) {
        for (const child of node.children) visit(child);
      }
    };
    visit(tree);
  };
}

export default defineConfig({
  site: 'https://vimanam.dev',
  base: '/nasca',
  outDir: './dist/nasca',
  markdown: {
    processor: unified({ remarkPlugins: [rewriteRepoLinks] }),
  },
  integrations: [
    starlight({
      title: 'Nasca',
      description:
        'Generate evidence-backed OpenAPI 3.1 contracts from source code. Deterministic citation verification, live probing, and Lean 4 models. CLI + MCP.',
      favicon: '/favicon.svg',
      logo: {
        src: './src/assets/nasca-mark.svg',
        alt: 'Nasca',
      },
      head: [
        {
          tag: 'link',
          attrs: { rel: 'preconnect', href: 'https://fonts.googleapis.com' },
        },
        {
          tag: 'link',
          attrs: { rel: 'preconnect', href: 'https://fonts.gstatic.com', crossorigin: '' },
        },
        {
          tag: 'link',
          attrs: {
            rel: 'stylesheet',
            href: 'https://fonts.googleapis.com/css2?family=JetBrains+Mono:wght@400;500;600&family=Schibsted+Grotesk:ital,wght@0,400..800;1,400..700&display=swap',
          },
        },
        {
          tag: 'meta',
          attrs: { property: 'og:type', content: 'website' },
        },
      ],
      customCss: ['./src/styles/custom.css'],
      components: {
        EditLink: './src/components/EditLink.astro',
        Header: './src/components/Header.astro',
      },
      social: [
        {
          icon: 'github',
          label: 'GitHub',
          href: 'https://github.com/noemaforge/nasca',
        },
      ],
      editLink: {
        baseUrl: 'https://github.com/noemaforge/nasca/edit/main/docs/',
      },
      expressiveCode: {
        themes: ['github-dark-default', 'github-light-default'],
        styleOverrides: {
          borderRadius: '0.5rem',
          codeFontFamily:
            "'JetBrains Mono', ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace",
        },
      },
      sidebar: [
        {
          label: 'Start here',
          items: [
            { label: 'Installation', slug: 'installation' },
            { label: 'Quickstart', slug: 'quickstart' },
            { label: 'Five-minute walkthrough', slug: 'walkthrough' },
            { label: 'Interactive demo', link: '/nasca/#source-to-contract' },
            { label: 'Nasca + Vimanam workflow', slug: 'nasca-and-vimanam' },
            { label: 'Why Nasca', slug: 'why-nasca' },
            { label: 'Nexus / Fireworks AI', slug: 'nexus-fireworks-ai' },
            { label: 'Contract generation approaches', slug: 'contract-generation-approaches' },
            { label: 'Agent setup guides', slug: 'setup-guides' },
          ],
        },
        {
          label: 'Drafting & citations',
          items: [
            { label: 'Evidence and citations', slug: 'evidence-and-citations' },
            { label: 'Framework adapters', slug: 'adapters' },
            { label: 'Framework support matrix', slug: 'framework-support' },
          ],
        },
        {
          label: 'Verification',
          items: [
            { label: 'Live probing', slug: 'probing' },
            { label: 'Porting with briefs', slug: 'porting' },
            { label: 'Trust model and guarantees', slug: 'trust-model' },
            { label: 'Nasca ❤️ Lean', slug: 'nasca-hearts-lean' },
          ],
        },
        {
          label: 'Reference',
          items: [{ label: 'CLI and MCP reference', slug: 'cli-and-mcp' }],
        },
        {
          label: 'Release notes',
          collapsed: true,
          items: [{ autogenerate: { directory: 'release-notes' } }],
        },
        {
          label: 'Benchmarks',
          items: [
            { label: 'Overview & dashboard', slug: 'benchmarks' },
            { label: 'Kindread benchmark', slug: 'benchmarks/kindread' },
            { label: 'Home Assistant benchmark', slug: 'benchmarks/home-assistant' },
            { label: 'Express benchmark', slug: 'benchmarks/express' },
            { label: 'FastAPI benchmark', slug: 'benchmarks/fastapi' },
            { label: 'Poocha benchmark', slug: 'benchmarks/poocha' },
            { label: 'fal-ai benchmark', slug: 'benchmarks/fal-ai' },
            { label: 'Go benchmark', slug: 'benchmarks/go' },
            { label: 'Keystone benchmark', slug: 'benchmarks/keystone' },
            { label: 'reddit-mod benchmark', slug: 'benchmarks/reddit-mod' },
            { label: 'Accuracy benchmark', slug: 'benchmarks/accuracy' },
            { label: 'Adversarial draft scorecard', slug: 'benchmarks/bad-drafts' },
            { label: 'Agent Cost benchmark', slug: 'benchmarks/agent-cost' },
          ],
        },
      ],
    }),
  ],
});
