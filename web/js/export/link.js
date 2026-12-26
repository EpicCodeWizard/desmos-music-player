/** The bookmarklet as a javascript: URL, for the href of a link people drag to their bookmarks. */
export async function bookmarkletLink() {
  const response = await fetch(new URL('./bookmarklet.js', import.meta.url));
  if (!response.ok) throw Error('Could not load the bookmarklet');
  return 'javascript:' + encodeURIComponent(await response.text());
}
