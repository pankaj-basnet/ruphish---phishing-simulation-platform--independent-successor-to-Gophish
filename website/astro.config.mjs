import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';
import sitemap from '@astrojs/sitemap';
import mdx from '@astrojs/mdx';
import { unified } from '@astrojs/markdown-remark';
import { existsSync } from 'node:fs';
import { documentationIntegration, remarkDocLinks, sourceRoot } from './tools/docs.mjs';
import { socialImage, siteName, titleDelimiter } from './src/site.ts';
import { resolve } from 'node:path';

const sections = [
  ['Getting started', 'getting-started'],
  ['User guide', 'user-guide'],
  ['Administration', 'administration'],
  ['HTTP API', 'api'],
  ['Migration and upgrades', 'migration'],
  ['Contributing', 'contributing'],
];

const site = 'https://www.ruphish.com';

export default defineConfig({
  site,
  output: 'static',
  trailingSlash: 'always',
  integrations: [
    documentationIntegration(),
    starlight({
      title: siteName,
      titleDelimiter,
      description: 'Guides and reference for running phishing simulations with Ruphish.',
      logo: { src: './src/assets/ruphish-wordmark-white.svg', alt: 'Ruphish', replacesTitle: true },
      favicon: '/favicon.svg',
      head: [
        {
          tag: 'meta',
          attrs: { property: 'og:image', content: new URL(socialImage, site).href },
        },
        { tag: 'meta', attrs: { property: 'og:image:alt', content: 'Ruphish' } },
      ],
      social: [
        { icon: 'github', label: 'Ruphish on GitHub', href: 'https://github.com/srothgan/ruphish' },
      ],
      customCss: ['./src/styles/fonts.css', './src/styles/theme.css', './src/styles/docs.css'],
      components: {
        Head: './src/components/DocsHead.astro',
        SocialIcons: './src/components/DocsLinks.astro',
        Footer: './src/components/DocsFooter.astro',
        ThemeProvider: './src/components/ThemeProvider.astro',
        ThemeSelect: './src/components/ThemeSelect.astro',
      },
      routeMiddleware: './src/docs-middleware.ts',
      disable404Route: true,
      sidebar: [
        { label: 'Documentation', slug: 'docs' },
        ...sections
          .filter(([, directory]) => existsSync(resolve(sourceRoot, directory)))
          .map(([label, directory]) => ({
            label,
            items: [{ autogenerate: { directory: `docs/${directory}`, collapsed: true } }],
            collapsed: directory !== 'getting-started',
          })),
      ],
      tableOfContents: { minHeadingLevel: 2, maxHeadingLevel: 3 },
      pagination: true,
      credits: true,
    }),
    mdx(),
    sitemap(),
  ],
  markdown: { processor: unified({ remarkPlugins: [remarkDocLinks] }) },
});
