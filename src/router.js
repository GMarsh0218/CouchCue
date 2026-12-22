import { useCallback, useEffect, useMemo, useRef, useSyncExternalStore } from 'react';
import { catalogParams, parseCatalog, parseTitleRef } from './catalog';

const viewPaths = { discover: '/', inbox: '/inbox', torrents: '/downloads', options: '/settings' };
const settingsScreens = ['prowlarr', 'tmdb', 'folders', 'limits', 'access', 'credits'];

function parseUrl(url) {
  const { pathname, search } = new URL(url, window.location.origin);
  const path = pathname.replace(/\/+$/, '') || '/';
  const screen = path.startsWith('/settings/') ? path.slice('/settings/'.length) : '';
  if (settingsScreens.includes(screen)) return { view: 'options', screen, title: '' };
  const view = Object.keys(viewPaths).find(key => viewPaths[key] === path) || 'discover';
  if (view !== 'discover') return { view, screen: 'root', title: '' };
  const title = new URLSearchParams(search).get('title');
  return { view, screen: 'root', catalog: catalogParams(parseCatalog(search)), title: parseTitleRef(title) ? title : '' };
}

function buildUrl({ view, screen = 'root', catalog = '', title = '' }) {
  if (view === 'options' && screen !== 'root') return `/settings/${screen}`;
  const search = view === 'discover' ? [catalog, title && `title=${title}`].filter(Boolean).join('&') : '';
  return viewPaths[view] + (search && `?${search}`);
}

const listeners = new Set();
const notify = () => listeners.forEach(listener => listener());
const currentUrl = () => window.location.pathname + window.location.search;
const currentRoute = () => parseUrl(currentUrl());
// Titles opened in the app get their own entry. Linked titles share theirs with the page.
const onTitleEntry = () => Boolean(window.history.state?.title);

// history.back() finishes later. Hold navigation until then so it can't undo the new page.
let leavingTitle = false;
let queued = null;
let onTitlePopState = null;

function goTo(url, { replace = false } = {}) {
  if (leavingTitle) { queued = [url, { replace }]; return; }
  if (url === currentUrl()) return;
  window.history[replace || onTitleEntry() ? 'replaceState' : 'pushState'](null, '', url);
  notify();
}

function writeTitle(title) {
  const route = currentRoute();
  const url = route.view === 'discover' ? buildUrl({ ...route, title }) : currentUrl();
  window.history[onTitleEntry() || route.title ? 'replaceState' : 'pushState'](
    onTitleEntry() || !route.title ? { title: true } : null, '', url);
  notify();
}

export function leaveTitle() {
  if (leavingTitle) return;
  if (onTitleEntry()) {
    leavingTitle = true;
    window.history.back();
  } else if (currentRoute().title) {
    window.history.replaceState(null, '', buildUrl({ ...currentRoute(), title: '' }));
    notify();
  }
}

// The title this URL asks for, ignoring one that is being closed.
export const linkedTitle = () => leavingTitle ? '' : currentRoute().title;

// Show unknown paths, trailing slashes and unusable parameters as the page they open.
const firstUrl = buildUrl(currentRoute());
if (firstUrl !== currentUrl()) {
  window.history.replaceState(window.history.state, '', firstUrl + window.location.hash);
}

window.addEventListener('popstate', () => {
  onTitlePopState?.();
  notify();
});

function subscribe(listener) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function useRoute() {
  const url = useSyncExternalStore(subscribe, currentUrl);
  const route = useMemo(() => parseUrl(url), [url]);
  // Remember the catalog so Discover reopens where it was left.
  const lastCatalog = useRef('');
  if (route.view === 'discover') lastCatalog.current = route.catalog;
  const catalogKey = lastCatalog.current;
  const catalog = useMemo(() => parseCatalog(catalogKey), [catalogKey]);

  const navigate = useCallback((view, screen) => goTo(buildUrl({ view, screen, catalog: lastCatalog.current })), []);
  const changeCatalog = useCallback((changes, options) => {
    const next = { ...parseCatalog(lastCatalog.current), ...changes };
    goTo(buildUrl({ view: 'discover', catalog: catalogParams(next) }), options);
  }, []);
  return { ...route, catalog, catalogKey, navigate, changeCatalog };
}

// Gives an open title its own history entry, so Back closes it and stays on the page.
// `title` goes in the URL when it can be linked. `close` returns false when the title
// must stay open, for example while sending.
export function useTitleHistory(open, title, close) {
  const latest = useRef();
  latest.current = { open, title, close };
  const wasOpen = useRef(false);

  useEffect(() => {
    const closing = wasOpen.current && !open;
    wasOpen.current = open;
    if (leavingTitle) return;
    const linked = currentRoute().title;
    if (open) {
      if ((!onTitleEntry() && !linked) || linked !== title) writeTitle(title);
    } else if (closing || !linked) leaveTitle();
  }, [open, title]);

  useEffect(() => {
    onTitlePopState = () => {
      const closedInApp = leavingTitle;
      leavingTitle = false;
      const next = queued;
      queued = null;
      if (next) goTo(...next);
      const { open, title, close } = latest.current;
      const linked = currentRoute().title;
      if (onTitleEntry() || linked) {
        // Forward can land on an inbox title that has no link to reopen it.
        if (!open && !linked) leaveTitle();
      } else if (open && (closedInApp || !close())) writeTitle(title);
    };
    return () => { onTitlePopState = null; };
  }, []);
}
