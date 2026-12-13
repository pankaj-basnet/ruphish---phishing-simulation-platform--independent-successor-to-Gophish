import { defineRouteMiddleware, type StarlightRouteData } from '@astrojs/starlight/route-data';
import { repository, pageTitle } from './site';

// Folder names are lowercase; these words keep their usual spelling in sentence-case labels.
const properWords: Record<string, string> = { api: 'API', gophish: 'Gophish' };

function folderLabel(name: string) {
  const words = name.split('-').map((word) => properWords[word] ?? word);
  return [words[0].charAt(0).toUpperCase() + words[0].slice(1), ...words.slice(1)].join(' ');
}

function capitalizeFolderLabels(entries: StarlightRouteData['sidebar']) {
  for (const entry of entries) {
    if (entry.type !== 'group') continue;
    if ('autogenerate' in entry) {
      entry.label = folderLabel(entry.label);
    }
    capitalizeFolderLabels(entry.entries);
  }
}

export const onRequest = defineRouteMiddleware((context) => {
  const route = context.locals.starlightRoute;
  capitalizeFolderLabels(route.sidebar);
  route.siteTitleHref = '/';
  const title = pageTitle(route.entry.data.title);
  route.head = route.head.filter(
    (tag) => !(tag.tag === 'meta' && (tag.attrs?.property === 'og:title' || tag.attrs?.name === 'twitter:title')),
  );
  route.head.push(
    { tag: 'meta', attrs: { property: 'og:title', content: title } },
    { tag: 'meta', attrs: { name: 'twitter:title', content: title } },
  );
  const file = route.entry.filePath?.replaceAll('\\', '/').split('/content/docs/docs/')[1];
  if (file && route.entry.data.editUrl !== false) {
    route.editUrl = new URL(`${repository}/edit/main/docs/${file}`);
  }
});
