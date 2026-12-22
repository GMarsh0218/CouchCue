import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { createPortal } from 'react-dom';
import './style.css';
import { OptionsPage, MoveTorrent } from './FolderOptions';
import { CreateSuggestionLink } from './GuestInvites';
import RescueReleaseDialog from './RescueReleaseDialog';
import ReleasePicker from './ReleasePicker';
import { genres, noFilters, parseTitleRef, ratings, titleRef, years } from './catalog';
import { leaveTitle, linkedTitle, useRoute, useTitleHistory } from './router';

const paths = {
  search: 'm21 21-4.5-4.5M19 10.5a8.5 8.5 0 1 1-17 0 8.5 8.5 0 0 1 17 0',
  arrow: 'M4 12h16m-6-6 6 6-6 6',
  computer: 'M3 4h18v13H3zM8 21h8m-4-4v4',
  close: 'm6 6 12 12M6 18 18 6',
  check: 'm5 12 4 4L19 6',
  inbox: 'M4 4h16l2 12v4H2v-4L4 4Zm-2 12h6l2 3h4l2-3h6',
  film: 'M3 3h18v18H3zM7 3v18M17 3v18M3 8h4m-4 8h4M17 8h4m-4 8h4',
  tv: 'M3 7h18v14H3zM8 2l4 5 4-5',
  download: 'M12 3v12m-5-5 5 5 5-5M4 16v5h16v-5',
  refresh: 'M21 10a9 9 0 1 0-2 8M21 4v6h-6',
  folder: 'M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z',
  pause: 'M8 5v14M16 5v14',
  resume: 'M6 4v16l13-8z',
  info: 'M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0M12 11v5m0-9v.2',
  move: 'M3 19V5h6l3 3h9v11H3ZM9 14h7m-3-3 3 3-3 3',
  remove: 'M4 6h16M4 12h10M4 18h8m4-4 6 6m0-6-6 6',
  trash: 'M3 6h18M9 6V3h6v3M6 6l1 15h10l1-15M10 10v7m4-7v7',
  more: 'M5 12h.01M12 12h.01M19 12h.01',
  github: 'M9 19c-5 1.5-5-2.5-7-3m14 6v-3.87a3.37 3.37 0 0 0-.94-2.61c3.14-.35 6.44-1.54 6.44-7A5.44 5.44 0 0 0 20 4.77 5.07 5.07 0 0 0 19.91 1S18.73.65 16 2.48a13.38 13.38 0 0 0-7 0C6.27.65 5.09 1 5.09 1A5.07 5.07 0 0 0 5 4.77a5.44 5.44 0 0 0-1.5 3.78c0 5.42 3.3 6.61 6.44 7A3.37 3.37 0 0 0 9 18.13V22',
  sun: 'M12 3v2m0 14v2M4.93 4.93l1.41 1.41m11.32 11.32 1.41 1.41M3 12h2m14 0h2M4.93 19.07l1.41-1.41m11.32-11.32 1.41-1.41M16 12a4 4 0 1 1-8 0 4 4 0 0 1 8 0',
  moon: 'M21 12.79A9 9 0 1 1 11.21 3a7 7 0 0 0 9.79 9.79Z',
};
const Icon = React.memo(function Icon({ name, size = 20, ...props }) {
  return <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" {...props}><path d={paths[name]} /></svg>;
});
const keyOf = item => `${item.source || (item.kind === 'tv' ? 'tvmaze' : 'yts')}-${item.kind}-${item.id}-${item.season?.id || ''}`;
const seasonLabel = season => season.number === 0 ? 'Specials' : season.number != null ? `Season ${season.number}` : season.name || 'Unnumbered season';
const requestId = () => Array.from(crypto.getRandomValues(new Uint8Array(16)), x => x.toString(16).padStart(2, '0')).join('');

const CATALOG_CACHE_TTL_MS = 180000;
const CATALOG_CACHE_MAX = 16;
const META_CACHE_MAX = 64;

function lruSet(map, key, value, max) {
  map.delete(key);
  if (map.size >= max) map.delete(map.keys().next().value);
  map.set(key, value);
}

function Dialog({ children, onClose, label, wide = false }) {
  const ref = useRef();
  const closeRef = useRef(onClose);
  closeRef.current = onClose;
  const [previous] = useState(() => (typeof document !== 'undefined' ? document.activeElement : null));
  useEffect(() => {
    const dialog = ref.current;
    const overlay = dialog.parentElement;
    const old = document.body.style.overflow;
    const background = [...document.body.children].filter(el => el !== overlay);
    const wasInert = background.map(el => el.inert);
    background.forEach(el => { el.inert = true; });
    document.body.style.overflow = 'hidden';
    const controls = () => [...dialog.querySelectorAll('button, input, select, textarea, a[href], [tabindex]')]
      .filter(el => !el.matches(':disabled') && el.tabIndex >= 0 && !el.closest('[hidden], [inert]') && el.getClientRects().length > 0);
    const focusFirst = () => (controls()[0] || dialog).focus();
    const repairFocus = () => {
      const active = document.activeElement;
      if (!active || !dialog.contains(active) || active.matches(':disabled') || active.closest('[hidden], [inert]') || !active.getClientRects().length) focusFirst();
    };
    const onMutation = mutations => {
      const active = document.activeElement;
      if (!active || !dialog.contains(active)) { focusFirst(); return; }
      for (let i = 0; i < mutations.length; i++) {
        const m = mutations[i];
        if (m.type === 'attributes') {
          if (m.target === active || m.target.contains(active)) { repairFocus(); return; }
        } else if (m.removedNodes.length) {
          repairFocus(); return;
        }
      }
    };
    if (!dialog.contains(document.activeElement)) focusFirst();
    function key(e) {
      if (e.key === 'Escape') { e.preventDefault(); closeRef.current(); }
      if (e.key === 'Tab') {
        e.preventDefault();
        const els = controls();
        const index = els.indexOf(document.activeElement);
        const next = index < 0 ? (e.shiftKey ? els.length - 1 : 0) : (index + (e.shiftKey ? -1 : 1) + els.length) % els.length;
        (els[next] || dialog).focus();
      }
    }
    const observer = new MutationObserver(onMutation);
    observer.observe(dialog, { subtree: true, childList: true, attributes: true, attributeFilter: ['disabled', 'hidden', 'inert', 'style', 'class', 'tabindex'] });
    document.addEventListener('keydown', key);
    document.addEventListener('focusin', repairFocus);
    return () => {
      observer.disconnect();
      document.removeEventListener('keydown', key);
      document.removeEventListener('focusin', repairFocus);
      background.forEach((el, index) => { el.inert = wasInert[index]; });
      document.body.style.overflow = old;
      if (previous?.isConnected) previous.focus();
    };
  }, []);
  return createPortal(<div className="overlay" onClick={e => { if (e.target === e.currentTarget) onClose(); }}><section ref={ref} tabIndex={-1} className={`dialog ${wide ? 'detail-dialog' : ''}`} role="dialog" aria-modal="true" aria-label={label}><button className="close icon-button" onClick={onClose} aria-label="Close dialog"><Icon name="close" /></button>{children}</section></div>, document.body);
}

const Poster = React.memo(function Poster({ item, variant = 'detail', priority = false }) {
  const src = variant === 'card' ? (item.posterThumb || item.poster) : (item.poster || item.posterThumb);
  const [failedSrc, setFailedSrc] = useState(null);
  const failed = failedSrc === src;
  return src && !failed
    ? <img src={src} alt="" loading={priority ? 'eager' : 'lazy'} decoding="async" fetchPriority={priority ? 'high' : undefined} onError={() => setFailedSrc(src)} />
    : <div className="poster-fallback"><Icon name={item.kind === 'tv' ? 'tv' : 'film'} size={40}/><span>{item.title}</span></div>;
});

function libraryItem(item) {
  const { kind, title, imdbId, tvdbId } = item;
  const tmdbId = item.tmdbId || (item.source === 'tmdb' ? item.id : undefined);
  return {
    key: keyOf(item), kind, title, year: Number(item.year) || undefined,
    imdbId: /^tt\d+$/.test(imdbId) ? imdbId : undefined,
    tmdbId: Number(tmdbId) || undefined,
    tvdbId: kind === 'tv' ? Number(tvdbId) || undefined : undefined,
    seasonNumber: item.season?.number,
  };
}

const LIBRARY_RETRY_DELAYS_MS = [1500, 2500, 4000, 6000, 6000];

function useLibraryMatches(api, list, code) {
  const [result, setResult] = useState(null);
  useEffect(() => {
    if (!code || !list?.length) {
      setResult(null);
      return;
    }
    const controller = new AbortController();
    const { signal } = controller;
    let timer;
    async function check(attempt) {
      const matches = {};
      let scanning = false;
      for (let start = 0; start < list.length; start += 100) {
        const items = list.slice(start, start + 100).map(libraryItem);
        const data = await api('/library/match', { method: 'POST', signal, body: JSON.stringify({ items }) });
        if (signal.aborted) return;
        Object.assign(matches, data.matches);
        scanning ||= data.scanning;
      }
      setResult({ list, code, matches });
      if (scanning && attempt < LIBRARY_RETRY_DELAYS_MS.length) {
        timer = setTimeout(() => check(attempt + 1).catch(() => {}), LIBRARY_RETRY_DELAYS_MS[attempt]);
      }
    }
    // Missing library data should never prevent browsing or opening a title.
    check(0).catch(() => {});
    return () => {
      controller.abort();
      clearTimeout(timer);
    };
  }, [api, list, code]);
  return result?.list === list && result?.code === code ? result.matches : {};
}

function LibraryBadge({ match, detail = false }) {
  if (!match?.inLibrary) return null;
  const seasons = detail && match.kind === 'tv' ? match.seasons : null;
  return <span className="library-badge">In library{seasons?.length > 0 &&
    ' · ' + (seasons.length === 1 ? (seasons[0] === 0 ? 'Specials' : 'Season ' + seasons[0]) : 'Seasons ' + seasons.join(', '))}</span>;
}

function formatShortDate(value, { relative = false, savedPrefix = false } = {}) {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return '';
  const now = new Date();
  const sameDay = date.getFullYear() === now.getFullYear() && date.getMonth() === now.getMonth() && date.getDate() === now.getDate();
  if (sameDay) {
    if (savedPrefix) return 'Saved today';
    if (relative) {
      const diffMins = Math.floor((now.getTime() - date.getTime()) / 60000);
      if (diffMins >= 0 && diffMins < 1) return 'Just now';
      if (diffMins >= 1 && diffMins < 60) return `${diffMins}m ago`;
      if (diffMins >= 60 && diffMins < 1440) return `${Math.floor(diffMins / 60)}h ago`;
    }
    return 'Today';
  }
  const sameYear = date.getFullYear() === now.getFullYear();
  const label = date.toLocaleDateString(undefined, sameYear
    ? { month: 'short', day: 'numeric' }
    : { month: 'short', day: 'numeric', year: 'numeric' });
  return savedPrefix ? `Saved ${label}` : label;
}

const MediaCard = React.memo(function MediaCard({ item, match, index, isInbox, onOpen, onRemove, removingReceipt }) {
  const removing = Boolean(removingReceipt);
  const isRemovingThis = removingReceipt === item.receiptId;
  return <div className="card-container">
    <button className="card" onClick={() => onOpen(item)} style={{ '--i': Math.min(index, 6) }}>
      <div className="poster">
        <Poster item={item} variant="card" priority={index < 6}/>
        <span className="type-pill">{item.kind === 'tv' ? 'SERIES' : 'FILM'}</span>
        {item.rating > 0 && <span className="rating"><span>★</span> {Number(item.rating).toFixed(1)}</span>}
        <span className="poster-action">{isInbox ? 'View details' : 'Take a closer look'}<Icon name="arrow" size={17}/></span>
      </div>
      <div className="card-meta">
        <h3>{item.title}</h3>
        <p>{item.year || 'Year unknown'}<span>·</span>{item.genres?.[0] || (item.kind === 'tv' ? 'TV series' : 'Movie')}</p>
        <LibraryBadge match={match}/>
        {item.season && <small className="inbox-season">{seasonLabel(item.season)}</small>}
        {isInbox && item.handlerWarning && <small className="error-text handler-warning">{item.handlerWarning}</small>}
      </div>
    </button>
    {isInbox && <div className="inbox-card-foot">
      {item.receivedAt && <small className="inbox-card-date">{formatShortDate(item.receivedAt, { savedPrefix: true })}</small>}
      <button type="button" className="inbox-remove" disabled={removing || !item.receiptId} aria-label={`Remove ${item.title}${item.season ? ` — ${seasonLabel(item.season)}` : ''} from Inbox`} onClick={() => onRemove(item)}>{isRemovingThis ? 'Removing…' : 'Remove'}</button>
    </div>}
  </div>;
});

const INITIAL_CARDS = 36;
const CARD_BATCH = 60;

const CatalogGrid = React.memo(function CatalogGrid({ list, matches, loading, page, isInbox, onOpen, onRemove, removingReceipt }) {
  const [rendered, setRendered] = useState(() => Math.min(list.length, INITIAL_CARDS));
  useEffect(() => {
    if (list.length <= INITIAL_CARDS) {
      setRendered(list.length);
      return;
    }
    setRendered(current => (current > INITIAL_CARDS && current <= list.length) ? current : INITIAL_CARDS);
  }, [list]);
  useEffect(() => {
    if (rendered >= list.length) return;
    const id = requestAnimationFrame(() => {
      setRendered(current => Math.min(list.length, current + CARD_BATCH));
    });
    return () => cancelAnimationFrame(id);
  }, [rendered, list.length]);
  const effective = list.length <= INITIAL_CARDS ? list.length : Math.max(rendered, INITIAL_CARDS);
  const shown = effective < list.length ? list.slice(0, effective) : list;
  return <div className="grid" aria-busy={loading}>
    {shown.map((item, index) => <MediaCard key={item.receiptId || keyOf(item)} item={item} match={matches[keyOf(item)]} index={index} isInbox={isInbox} onOpen={onOpen} onRemove={onRemove} removingReceipt={removingReceipt}/>)}
    {loading && page === 1 && Array.from({ length: 6 }, (_, i) => <div className="skeleton" key={`sk-${i}`}><div/><span/><span/></div>)}
  </div>;
});

const bytes = value => {
  const n = Math.max(0, Number(value) || 0);
  const unit = Math.min(3, Math.floor(Math.log2(n || 1) / 10));
  return `${(n / 1024 ** unit).toFixed(unit ? 1 : 0)} ${['B', 'KB', 'MB', 'GB'][unit]}`;
};
const remaining = seconds => {
  if (!(seconds > 0)) return '—';
  const minutes = Math.ceil(seconds / 60);
  return minutes < 60 ? `${minutes} min` : minutes < 1440 ? `${Math.floor(minutes / 60)}h ${minutes % 60}m` : `${Math.floor(minutes / 1440)}d ${Math.floor(minutes % 1440 / 60)}h`;
};

const RELEASE_TAG_RE = /^(?:2160p|1080p|1080i|720p|576p|480p|4k|uhd|bluray|blu-ray|bdrip|brrip|web-dl|webdl|webrip|web|hdtv|dvdrip|remux|hdr10\+?|hdr|dv|dovi|sdr|x264|x265|h264|h265|hevc|avc|av1|xvid|aac\d*(?:\.\d)?|ac3|eac3|ddp\d*(?:\.\d)?|dd\d*(?:\.\d)?|dts(?:-hd)?|truehd|atmos|flac|mp3|10bit|8bit|proper|repack|internal|extended|unrated|directors|theatrical|imax|complete|nf|amzn|atvp|dsnp|hmax|pcok|hulu|yify|yts|rarbg|eztv|ettv|tgx|qxr|sparks|ntb|flux|rovers)$/i;

function parseReleaseName(rawName, kind) {
  const raw = String(rawName || '').trim();
  const explicitKind = kind === 'movie' || kind === 'tv' ? kind : '';
  if (!raw) {
    return { title: 'Waiting for metadata…', raw: '', hasRawRelease: false, mediaKind: explicitKind || 'media', quality: '' };
  }
  let quality = '';
  if (/(?:^|[\s._\-\[(])(2160p|4k|uhd)(?:$|[\s._\-\])])/i.test(raw)) quality = '4K';
  else if (/(?:^|[\s._\-\[(])1080[pi](?:$|[\s._\-\])])/i.test(raw)) quality = '1080p';
  else if (/(?:^|[\s._\-\[(])720p(?:$|[\s._\-\])])/i.test(raw)) quality = '720p';
  else if (/(?:^|[\s._\-\[(])(480p|576p)(?:$|[\s._\-\])])/i.test(raw)) quality = 'SD';

  const hasDelimiters = /[._]/.test(raw);
  const tokens = raw.split(/[\s._]+/).filter(Boolean);
  const cleanTok = tok => tok.replace(/^[\[(]+|[\])]+$/g, '');
  const isYear = tok => /^(?:19\d{2}|20\d{2})$/.test(tok);
  const isTagAt = idx => {
    if (idx >= tokens.length) return false;
    const t = cleanTok(tokens[idx]);
    if (RELEASE_TAG_RE.test(t)) return true;
    if (/^h$/i.test(t) && idx + 1 < tokens.length && /^(?:264|265)$/.test(cleanTok(tokens[idx + 1]))) return true;
    return false;
  };
  const seasonAt = idx => {
    if (idx >= tokens.length) return null;
    const t = cleanTok(tokens[idx]);
    const se = t.match(/^s(\d{1,2})e(\d{1,2})(?:-?e(\d{1,2}))?$/i);
    if (se) return t.toUpperCase();
    const s = t.match(/^s(\d{1,2})$/i);
    if (s) return `Season ${Number(s[1])}`;
    if (/^season$/i.test(t) && idx + 1 < tokens.length && /^\d{1,2}$/.test(cleanTok(tokens[idx + 1]))) {
      return `Season ${Number(cleanTok(tokens[idx + 1]))}`;
    }
    return null;
  };

  let cut = tokens.length;
  let seasonLabel = '';
  let year = '';
  for (let i = 0; i < tokens.length; i++) {
    const s = seasonAt(i);
    if (s) {
      seasonLabel = s;
      cut = i;
      break;
    }
    if (i > 0 && isTagAt(i)) {
      cut = i;
      break;
    }
    const t = cleanTok(tokens[i]);
    if (i > 0 && isYear(t)) {
      const nextIsSignal = i === tokens.length - 1 ? hasDelimiters : (isTagAt(i + 1) || Boolean(seasonAt(i + 1)) || /^[\[(]/.test(tokens[i]));
      if (nextIsSignal) {
        year = t;
        cut = i;
        break;
      }
    }
  }

  let prefix = tokens.slice(0, cut).join(' ').replace(/[\s\-–:(\[]+$/, '').trim();
  let title = raw;
  if (seasonLabel) title = prefix ? `${prefix} — ${seasonLabel}` : seasonLabel;
  else if (year) title = prefix ? `${prefix} (${year})` : year;
  else if (cut < tokens.length && prefix) title = prefix;
  else if (hasDelimiters) title = tokens.join(' ').trim() || raw;

  const mediaKind = explicitKind || (seasonLabel ? 'tv' : (year || quality) ? 'movie' : 'media');
  return { title, raw, hasRawRelease: title !== raw, mediaKind, quality };
}

function transferDestination(t) {
  if (t.moving) {
    return { primary: `Moving to ${t.moving_to || 'selected folder'}…`, staging: '' };
  }
  const hasMoveTarget = Boolean(t.move_completed && t.move_completed_path);
  if (!t.is_finished && hasMoveTarget) {
    const staging = t.download_location && t.download_location !== t.move_completed_path ? t.download_location : '';
    return { primary: `Transfers to ${t.move_completed_path}`, staging };
  }
  if (!t.is_finished && t.download_location) {
    return { primary: `Transfers to ${t.download_location}`, staging: '' };
  }
  return { primary: '', staging: '' };
}

const TorrentCard = React.memo(function TorrentCard({ t, showAdvanced, menuOpen, onToggleMenu, canManageFolders, removingId, actionId, onPauseResume, onMove, onRemove, onRecover, onRescue }) {
  const progress = Math.min(100, Math.max(0, Number(t.progress) || 0));
  const parsed = useMemo(() => parseReleaseName(t.name, t.kind), [t.name, t.kind]);
  const dest = useMemo(() => transferDestination(t), [t.moving, t.moving_to, t.is_finished, t.move_completed, t.move_completed_path, t.download_location]);
  const isError = t.state === 'Error' || t.state === 'Deleting';
  const isPaused = t.state === 'Paused' || t.state === 'Queued';
  const isDownloading = t.state === 'Downloading';
  const isSeeding = t.state === 'Seeding';
  const stateClass = isError ? 'torrent-state-error' : isPaused ? 'torrent-state-muted' : '';
  const sleeveClass = isError ? 'torrent-sleeve-error' : parsed.mediaKind === 'tv' ? 'torrent-sleeve-tv' : 'torrent-sleeve-movie';
  const [detailsOpen, setDetailsOpen] = useState(false);
  const toggle = t.action === 'retry' ? 'Retry' : t.action === 'resume' || (!t.action && t.state === 'Paused') ? 'Resume' : 'Pause';
  const sleeveIcon = parsed.mediaKind === 'tv' ? 'tv' : parsed.mediaKind === 'movie' ? 'film' : 'download';
  const posterSrc = t.poster || t.posterThumb || '';
  const [failedPoster, setFailedPoster] = useState(null);
  const showPoster = Boolean(posterSrc) && failedPoster !== posterSrc;
  const ratioNum = Number(t.ratio);
  const hasRatio = Number.isFinite(ratioNum);
  const downRate = Number(t.download_payload_rate) || 0;
  const upRate = Number(t.upload_payload_rate) || 0;
  const hasPeers = t.num_seeds != null || t.num_peers != null;
  const isRemoving = removingId === t.torrent_id;
  const removeDisabled = Boolean(t.moving || t.deletion_pending) || removingId !== null || actionId !== null;
  const controlsDisabled = Boolean(t.moving || t.deletion_pending || t.recovery_paths?.length) || removingId !== null || actionId !== null;

  return <article className={`torrent-card ${isError ? 'is-error' : isPaused ? 'is-paused' : ''}`}>
    <div className={`torrent-sleeve ${sleeveClass}`}>
      <div className="torrent-poster-frame">
        {showPoster
          ? <img src={posterSrc} alt="" loading="lazy" decoding="async" onError={() => setFailedPoster(posterSrc)}/>
          : <div className="torrent-poster-fallback" aria-hidden="true"><Icon name={sleeveIcon} size={22}/></div>}
      </div>
    </div>
    <div className="torrent-body">
      <div className="torrent-title">
        <div className="torrent-title-text">
          <h2>{parsed.title}{parsed.quality && <> <span className="torrent-quality">{parsed.quality}</span></>}</h2>
          {(t.moving || showAdvanced) && dest.primary && <p className="torrent-destination"><Icon name="folder" size={13}/><span>{dest.primary}</span></p>}
          {showAdvanced && parsed.raw && (parsed.hasRawRelease || dest.staging) && <div className="torrent-advanced-meta">
            {parsed.hasRawRelease && <p className="torrent-raw-name">{parsed.raw}</p>}
            {dest.staging && <p className="torrent-staging">Downloading in {dest.staging}</p>}
          </div>}
        </div>
        {t.action !== null && <button className={`torrent-toggle${toggle === 'Pause' ? ' torrent-toggle-pause' : ''}`} aria-label={`${toggle} ${parsed.title}`} title={toggle} disabled={controlsDisabled} onClick={() => onPauseResume(t)}>
          {actionId === t.torrent_id ? '…' : <Icon name={toggle === 'Retry' ? 'refresh' : toggle.toLowerCase()} size={17}/>}
        </button>}
      </div>
      <div className="torrent-stats">
        <span className={`torrent-state ${stateClass}`}><span className="torrent-state-dot" aria-hidden="true"/>{t.state || 'Unknown'}</span>
        {(isDownloading || showAdvanced) && <span>↓ {bytes(downRate)}/s</span>}
        {(isSeeding || showAdvanced) && <span>↑ {bytes(upRate)}/s</span>}
        {isDownloading && <span>{remaining(t.eta)}{t.eta > 0 ? ' left' : ''}</span>}
        {hasPeers && showAdvanced && <span>{t.num_seeds ?? '—'} seeds / {t.num_peers ?? '—'} peers</span>}
      </div>
      <div className="torrent-progress-row">
        <progress max="100" value={progress} aria-label={`${parsed.title} progress`}/>
        <span className="torrent-progress-label"><strong>{Number(progress.toFixed(1))}%</strong></span>
      </div>
      {t.stalled && <div className="torrent-stalled">
        <span><strong>Stalled</strong> &mdash; no progress for {Math.floor(t.stalled_seconds / 60)} min &middot; {t.num_peers ?? 0} peers</span>
        {t.can_rescue && <button className="primary" disabled={controlsDisabled} onClick={() => onRescue(t)}>Try another release</button>}
      </div>}
      {t.error && <p className="error-text torrent-alert" role="alert">{t.error}</p>}
      {t.pause_reason && t.pause_reason !== 'seeding_stopped' && <p className="torrent-pause-reason">{{ manual: 'Paused by you.', ratio: 'Target share ratio reached.', ratio_reached: 'Target share ratio reached.' }[t.pause_reason] || String(t.pause_reason).replaceAll('_', ' ')}{String(t.pause_reason).toLowerCase().includes('ratio') && ' · Resume to continue sharing beyond the target ratio.'}</p>}
      {t.recovery_paths?.length === 2 && canManageFolders && <div className="torrent-recovery"><p>Reconcile the files in both folders first, then choose the folder to use. Both folders will be kept and the chosen files rechecked.</p>{t.recovery_metadata_fetching && <p role="status">Fetching torrent metadata. Choose the folder again when it is ready.</p>}{t.recovery_metadata_error && <p className="error-text" role="alert">{t.recovery_metadata_error}</p>}{t.recovery_paths.map((path, i) => <p key={i}>{path} <button className="secondary" disabled={actionId !== null || t.deletion_pending || t.recovery_metadata_fetching} onClick={() => onRecover(t, i === 0 ? 'source' : 'destination')}>Use this folder</button></p>)}</div>}
      <div className="torrent-bottom">
        <div className="torrent-stats">
          <span><strong>{bytes(t.total_done)}</strong> / {bytes(t.total_wanted)}</span>
          {hasRatio && <span className="torrent-ratio">Ratio <strong>{ratioNum.toFixed(2)}</strong></span>}
        </div>
        <div className="torrent-actions">
          <button type="button" className="secondary torrent-menu-trigger" aria-label={`More actions for ${parsed.title}`} aria-expanded={menuOpen} onClick={() => onToggleMenu(t.torrent_id)}><Icon name="more" size={18}/></button>
        </div>
      </div>
    </div>
    {menuOpen && <div className="torrent-menu">
      {t.stalled && t.can_rescue && <button disabled={controlsDisabled} onClick={() => onRescue(t)}>Try another release</button>}
      <button onClick={() => setDetailsOpen(true)}><Icon name="info" size={17}/>View details</button>
      {canManageFolders && <button disabled={controlsDisabled} onClick={() => onMove(t)}><Icon name="move" size={17}/>Move download</button>}
      <button disabled={removeDisabled} onClick={() => onRemove(t)}><Icon name="remove" size={17}/>{isRemoving ? 'Removing…' : 'Remove from Downloads'}</button>
      <button className="danger" disabled={removeDisabled} onClick={() => onRemove(t, true)}><Icon name="trash" size={17}/>Delete files</button>
    </div>}
    {detailsOpen && <Dialog label="Download details" onClose={() => setDetailsOpen(false)}>
      <h2>Download details</h2>
      <div className="torrent-details">
        <p>{parsed.raw || parsed.title}</p>
        <p>{bytes(t.total_done)} / {bytes(t.total_wanted)} · {t.state}</p>
        {dest.primary && <p>{dest.primary}</p>}
        {t.download_location && (dest.staging || !dest.primary || t.moving) && <p>Current folder · {t.download_location}</p>}
        <p>↓ {bytes(downRate)}/s · ↑ {bytes(upRate)}/s</p>
        {hasPeers && <p>{t.num_seeds ?? '—'} seeds / {t.num_peers ?? '—'} peers</p>}
      </div>
    </Dialog>}
  </article>;
});

function DownloadsPage({ showAdvanced, api, code, configured, engineError, canManageFolders }) {
  const [removingId, setRemovingId] = useState(null);
  const [removeError, setRemoveError] = useState('');
  const removalBusy = useRef(false);
  const [rescue, setRescue] = useState(null);
  const [movingTorrent, setMovingTorrent] = useState(null);
  const [moveMessage, setMoveMessage] = useState('');
  const [actionId, setActionId] = useState(null);
  const actionBusy = useRef(false);
  const [items, setItems] = useState([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');
  const [refresh, setRefresh] = useState(0);
  const [filter, setFilter] = useState('all');
  const [openMenuId, setOpenMenuId] = useState(null);
  const toggleMenu = useCallback(id => {
    setOpenMenuId(cur => cur === id ? null : id);
  }, []);
  useEffect(() => {
    if (!openMenuId) return;
    const onDocClick = e => {
      if (!e.target.closest?.('.torrent-menu, .torrent-menu-trigger, .overlay')) setOpenMenuId(null);
    };
    const onKey = e => {
      if (e.key !== 'Escape' || document.querySelector('.overlay')) return;
      document.querySelector('.torrent-menu-trigger[aria-expanded="true"]')?.focus();
      setOpenMenuId(null);
    };
    document.addEventListener('click', onDocClick);
    document.addEventListener('keydown', onKey);
    return () => { document.removeEventListener('click', onDocClick); document.removeEventListener('keydown', onKey); };
  }, [openMenuId]);
  useEffect(() => {
    if (!configured) { setLoading(false); return; }
    let controller;
    let timer;
    let first = true;
    async function load(silent = false) {
      // Replace any request still in flight so only one polling loop survives.
      controller?.abort();
      clearTimeout(timer);
      controller = new AbortController();
      const { signal } = controller;
      if (!silent) setLoading(true);
      try {
        let offset = 0, total = 0, all = [];
        do {
          const data = await api(`/downloads?offset=${offset}`, { signal });
          all.push(...data.items); total = data.total; offset += data.items.length;
          if (!data.items.length) break;
        } while (offset < total);
        if (!signal.aborted) {
          setItems([...new Map(all.map(t => [t.torrent_id, t])).values()]);
          setError('');
        }
      } catch (err) { if (!signal.aborted) setError(err.message); }
      finally {
        if (!signal.aborted) {
          if (!silent || first) setLoading(false);
          first = false;
          timer = setTimeout(() => { if (!document.hidden) load(true); }, 2000);
        }
      }
    }
    function onVisibility() {
      if (!document.hidden) load(true);
    }
    document.addEventListener('visibilitychange', onVisibility);
    load(false);
    return () => { document.removeEventListener('visibilitychange', onVisibility); controller.abort(); clearTimeout(timer); };
  }, [api, code, configured, refresh]);
  const removeTorrent = useCallback(async (torrent, deleteFiles = false) => {
    if (removalBusy.current) return;
    const name = torrent.name || 'this download';
    const folder = torrent.download_location ? `\n${torrent.download_location}` : '';
    const prompt = deleteFiles
      ? `Permanently delete the downloaded files for ${name} and remove it from Downloads? This cannot be undone.${folder}`
      : `Remove ${name} from Downloads? The transfer will stop and the files will stay on disk.${folder}`;
    if (!window.confirm(prompt)) return;
    removalBusy.current = true;
    setRemovingId(torrent.torrent_id); setRemoveError(''); setMoveMessage('');
    try {
      const result = await api('/downloads/remove', { method: 'POST', body: JSON.stringify({ torrentId: torrent.torrent_id, ...(deleteFiles ? { deleteFiles: true } : {}) }) });
      setItems(current => current.filter(t => t.torrent_id !== torrent.torrent_id));
      setOpenMenuId(cur => cur === torrent.torrent_id ? null : cur);
      setMoveMessage(result.message);
    } catch (err) { setRemoveError(err.message); }
    finally { removalBusy.current = false; setRemovingId(null); setRefresh(r => r + 1); }
  }, [api]);
  const changePaused = useCallback(async torrent => {
    if (actionBusy.current) return;
    actionBusy.current = true;
    setActionId(torrent.torrent_id); setRemoveError(''); setMoveMessage('');
    const action = torrent.action === 'retry' ? 'resume' : (torrent.action || (torrent.state === 'Paused' ? 'resume' : 'pause'));
    try {
      const result = await api(`/downloads/${action}`, { method: 'POST', body: JSON.stringify({ torrentId: torrent.torrent_id }) });
      setMoveMessage(result.message || (action === 'resume' ? 'Download resumed.' : 'Download paused.'));
      setRefresh(r => r + 1);
    } catch (err) { setRemoveError(err.message); }
    finally { actionBusy.current = false; setActionId(null); }
  }, [api]);
  const recoverStorage = useCallback(async (torrent, choice) => {
    if (actionBusy.current || !window.confirm('Have you reconciled the files in both folders? Use the selected folder and recheck its files? Both folders will be kept.')) return;
    actionBusy.current = true; setActionId(torrent.torrent_id); setRemoveError('');
    try {
      const result = await api('/downloads/recover-storage', { method: 'POST', body: JSON.stringify({ torrentId: torrent.torrent_id, choice }) });
      setMoveMessage(result.message); setRefresh(r => r + 1);
    } catch (err) { setRemoveError(err.message); }
    finally { actionBusy.current = false; setActionId(null); }
  }, [api]);
  const startMove = useCallback(torrent => { setMoveMessage(''); setMovingTorrent(torrent); }, []);
  const { transferring, totalDown, totalUp, visible } = useMemo(() => {
    let transferringCount = 0, down = 0, up = 0;
    const filtered = [];
    for (let i = 0; i < items.length; i++) {
      const t = items[i];
      const d = Number(t.download_payload_rate) || 0;
      const u = Number(t.upload_payload_rate) || 0;
      const isActive = d > 0 || u > 0;
      if (isActive) transferringCount++;
      down += d;
      up += u;
      if (filter === 'all' || (filter === 'stalled' ? t.stalled === true : filter === 'active' ? isActive : t.state === filter)) filtered.push(t);
    }
    return { transferring: transferringCount, totalDown: down, totalUp: up, visible: filtered };
  }, [items, filter]);
  return <section className="torrents-page">
    {!configured ? <div className="empty"><Icon name="download" size={32}/><h3>Downloads are unavailable.</h3><p role="alert">{engineError}</p></div> : <>
      <div className="torrent-summary"><div><span>Downloads</span><strong>{items.length}</strong></div><div><span>Transferring</span><strong>{transferring}</strong></div><div><span>Download speed</span><strong>{bytes(totalDown)}/s</strong></div><div><span>Upload speed</span><strong>{bytes(totalUp)}/s</strong></div></div>
      <div className="torrent-toolbar">
        <label className="sort">Show <select aria-label="Filter torrents" value={filter} onChange={e => setFilter(e.target.value)}>{[['all','All torrents'],['active','Actively transferring'],['stalled', 'Stalled'],['Downloading','Downloading'],['Seeding','Seeding'],['Paused','Paused'],['Queued','Queued'],['Error','Error']].map(([value,label]) => <option key={value} value={value}>{label}</option>)}</select></label>
        <div className="torrent-toolbar-actions">
          <button className="secondary" aria-label="Refresh" title="Refresh" disabled={loading} onClick={() => setRefresh(r => r + 1)}><Icon name="refresh"/></button>
        </div>
      </div>
      {loading && <p role="status">Updating downloads…</p>}
      {error && <div className="notice error" role="alert">{error} <button onClick={() => setRefresh(r => r + 1)}>Try again</button></div>}
      {removeError && <div className="notice error" role="alert">{removeError}</div>}
      <p role="status">{moveMessage}</p><div className="torrent-list" aria-busy={loading}>{visible.map(t => <TorrentCard key={t.torrent_id} t={t} showAdvanced={showAdvanced} menuOpen={openMenuId === t.torrent_id} onToggleMenu={toggleMenu} canManageFolders={canManageFolders} removingId={removingId} actionId={actionId} onPauseResume={changePaused} onMove={startMove} onRemove={removeTorrent} onRecover={recoverStorage} onRescue={setRescue}/>)}</div>
      {!loading && !error && visible.length === 0 && <div className="empty"><Icon name="download" size={32}/><h3>{items.length ? 'No torrents match this filter.' : 'Your download queue is empty.'}</h3><p>{items.length ? 'Choose another filter to see more torrents.' : 'Start a download from Discover to see it here.'}</p></div>}
    </>}
    {rescue && <RescueReleaseDialog Dialog={Dialog} torrent={rescue} api={api} showAdvanced={showAdvanced}
      onClose={() => setRescue(null)} onReplaced={message => {
        setRescue(null);
        setOpenMenuId(null);
        setMoveMessage(message);
        setRefresh(r => r + 1);
      }}/>}
    {canManageFolders && movingTorrent && <MoveTorrent api={api} torrent={movingTorrent} Dialog={Dialog} onClose={() => setMovingTorrent(null)} onMoved={message => { setMoveMessage(message); setMovingTorrent(null); setRefresh(r => r + 1); }}/>}
  </section>;
}

function useTheme() {
  const [preference, setPreference] = useState(() => {
    try {
      const saved = localStorage.getItem('couch-theme');
      return saved === 'dark' || saved === 'light' ? saved : null;
    } catch { return null; }
  });
  const [systemDark, setSystemDark] = useState(() =>
    typeof window !== 'undefined' && Boolean(window.matchMedia?.('(prefers-color-scheme: dark)').matches)
  );
  useEffect(() => {
    const media = window.matchMedia?.('(prefers-color-scheme: dark)');
    if (!media) return;
    const onChange = event => setSystemDark(event.matches);
    setSystemDark(media.matches);
    media.addEventListener('change', onChange);
    return () => media.removeEventListener('change', onChange);
  }, []);
  const isDark = preference ? preference === 'dark' : systemDark;
  useEffect(() => {
    if (preference) document.documentElement.dataset.theme = preference;
    else delete document.documentElement.dataset.theme;
    const meta = document.querySelector('meta[name="theme-color"]');
    if (meta) meta.setAttribute('content', isDark ? '#181d1a' : '#f6f5ef');
  }, [preference, isDark]);
  const themeMode = preference || 'system';
  const setThemeMode = useCallback(mode => {
    const next = mode === 'light' || mode === 'dark' ? mode : null;
    setPreference(next);
    try {
      if (next) localStorage.setItem('couch-theme', next);
      else localStorage.removeItem('couch-theme');
    } catch {}
  }, []);
  const toggleTheme = useCallback(() => {
    setThemeMode(isDark ? 'light' : 'dark');
  }, [isDark, setThemeMode]);
  return { isDark, themeMode, setThemeMode, toggleTheme };
}

function deviceName() {
  const ua = navigator.userAgent;
  const system = ['iPhone', 'iPad', 'Android', 'Windows', 'Macintosh', 'Linux'].find(name => ua.includes(name));
  const browser = /Edg/.test(ua) ? 'Edge' : /Firefox|FxiOS/.test(ua) ? 'Firefox' : /Chrome|CriOS/.test(ua) ? 'Chrome' : /Safari/.test(ua) ? 'Safari' : '';
  return [system, browser].filter(Boolean).join(' · ') || 'This browser';
}

function clearGuest() {
  for (const key of ['couch-guest-token', 'couch-guest-name', 'couch-guest-name-prefill']) {
    sessionStorage.removeItem(key);
  }
}

function leaveGuest() {
  clearGuest();
  window.location.reload();
}

function GuestName({ computer, name, onSave }) {
  const [value, setValue] = useState(name || sessionStorage.getItem('couch-guest-name-prefill') || '');
  return <>
    <h2>{name ? 'Change your name' : 'Suggest movies and TV shows'}</h2>
    <p>Connected to {computer}. Enter your name so they know who suggested each title.</p>
    <form className="guest-form" onSubmit={event => {
      event.preventDefault();
      if (value.trim()) onSave(value.trim());
    }}>
      <label htmlFor="guest-name">Your name</label>
      <input id="guest-name" maxLength={40} required value={value} onChange={event => setValue(event.target.value)}/>
      <button className="primary" disabled={!value.trim()}>{name ? 'Save name' : 'Start suggesting'}</button>
    </form>
    <button className="disconnect" onClick={leaveGuest}>Leave guest mode</button>
  </>;
}

function parseGuestHash() {
  if (!window.location.hash.startsWith('#suggest=')) return false;
  const params = new URLSearchParams(window.location.hash.slice(1));
  window.history.replaceState(null, '', '/');
  clearGuest();
  sessionStorage.setItem('couch-guest-token', params.get('suggest'));
  sessionStorage.setItem('couch-guest-name-prefill', (params.get('name') || '').trim().slice(0, 40));
  return true;
}

function App() {
  const [session, setSession] = useState(() => {
    parseGuestHash();
    return 0;
  });
  useEffect(() => {
    function changeSession() {
      if (parseGuestHash()) setSession(value => value + 1);
    }
    window.addEventListener('hashchange', changeSession);
    return () => window.removeEventListener('hashchange', changeSession);
  }, []);

  // Give each invite fresh credentials, caches, dialogs and request lifetimes.
  return <Session key={session}/>;
}

function Session() {
  const [showAdvanced, setShowAdvanced] = useState(() => {
    try { return localStorage.getItem('couch-downloads-advanced') === '1'; } catch { return false; }
  });
  const toggleAdvanced = useCallback(checked => {
    setShowAdvanced(checked);
    try { localStorage.setItem('couch-downloads-advanced', checked ? '1' : '0'); } catch {}
  }, []);
  const { isDark, themeMode, setThemeMode, toggleTheme } = useTheme();
  const [auth, setAuth] = useState(() => {
    const guestToken = sessionStorage.getItem('couch-guest-token');
    if (guestToken !== null) return { guestToken };
    const token = localStorage.getItem('couch-device-token');
    return token ? { token } : { pairingCode: sessionStorage.getItem('couch-code') };
  });
  const [remember, setRemember] = useState(false);
  const [label, setLabel] = useState(deviceName);
  const [deviceStatus, setDeviceStatus] = useState(null);
  const isGuest = auth.guestToken != null;
  const [guestName, setGuestName] = useState(() => sessionStorage.getItem('couch-guest-name') || '');
  const [guestRevoked, setGuestRevoked] = useState(isGuest && !auth.guestToken);
  const [editingName, setEditingName] = useState(false);
  function saveName(name) {
    sessionStorage.setItem('couch-guest-name', name);
    setGuestName(name);
    setEditingName(false);
  }
  const code = isGuest ? (guestRevoked ? '' : 'guest') : auth.token ? 'device' : auth.pairingCode || '';
  const [codeInput, setCodeInput] = useState('');
  const [pairOpen, setPairOpen] = useState(false);
  const [pairError, setPairError] = useState('');
  const [pairing, setPairing] = useState(false);
  const [computer, setComputer] = useState('');
  const [reconnecting, setReconnecting] = useState(false);
  const currentAuth = useRef(auth);
  useEffect(() => () => { currentAuth.current = null; }, []);
  const { view: routeView, screen: settingsScreen, title: routeTitle, catalog, catalogKey, navigate, changeCatalog } = useRoute();
  const { searchQuery, kind, sort, filters } = catalog;
  const view = isGuest ? 'discover' : routeView;
  const [shown, setShown] = useState({ view, catalogKey, searchQuery });
  const [query, setQuery] = useState(searchQuery);
  const [filtersOpen, setFiltersOpen] = useState(false);
  const filtersActive = Object.values(filters).some(Boolean);
  const updateFilter = (name, value) => changeCatalog({ filters: { ...filters, [name]: value } }, { replace: true });
  const [items, setItems] = useState([]);
  const [page, setPage] = useState(1);
  const [more, setMore] = useState(false);
  const [pageComplete, setPageComplete] = useState(false);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState('');
  const [warnings, setWarnings] = useState([]);
  const [selected, setSelected] = useState(null);
  const [titleError, setTitleError] = useState('');
  const [titleRetry, setTitleRetry] = useState(0);
  const [seasons, setSeasons] = useState([]);
  const [seasonId, setSeasonId] = useState('');
  const [seasonsLoading, setSeasonsLoading] = useState(false);
  const [seasonError, setSeasonError] = useState('');
  const [seasonRetry, setSeasonRetry] = useState(0);
  const [sending, setSending] = useState(false);
  const [sent, setSent] = useState(false);
  const [sendError, setSendError] = useState('');
  const [sendWarning, setSendWarning] = useState('');
  const [libraryAvailable, setLibraryAvailable] = useState(false);
  const [canManageFolders, setCanManageFolders] = useState(false);
  const [engineReady, setEngineReady] = useState(false);
  const [engineError, setEngineError] = useState('');
  const [downloadSending, setDownloadSending] = useState(false);
  const [catalogRefresh, setCatalogRefresh] = useState(0);
  const [inboxRefresh, setInboxRefresh] = useState(0);
  const [inbox, setInbox] = useState([]);
  const [suggestions, setSuggestions] = useState([]);
  const inboxHeading = useRef(null);
  const [approval, setApproval] = useState('');
  const [removingReceipt, setRemovingReceipt] = useState('');
  const [inboxMessage, setInboxMessage] = useState('');
  const [inboxError, setInboxError] = useState('');
  const sendId = useRef('');
  const searchRef = useRef();
  const catalogCache = useRef(new Map());
  const detailsCache = useRef(new Map());
  const seasonsCache = useRef(new Map());
  const releasesCache = useRef(new Map());
  const lastCatalogRefresh = useRef(0);
  const connected = Boolean(code && computer);
  const canBrowse = !isGuest || (connected && Boolean(guestName));

  const clearCaches = useCallback(() => {
    catalogCache.current.clear();
    detailsCache.current.clear();
    seasonsCache.current.clear();
    releasesCache.current.clear();
  }, []);

  useEffect(() => {
    if (!connected) setSelected(null);
  }, [connected]);

  const closePairDialog = useCallback(() => {
    setPairOpen(false);
    setCodeInput('');
    setRemember(false);
    setPairError('');
  }, []);

  // Back and Forward change these too, so reset here instead of in each handler.
  if (shown.view !== view || shown.catalogKey !== catalogKey) {
    setShown({ view, catalogKey, searchQuery });
    if (shown.searchQuery !== searchQuery) setQuery(searchQuery);
    setPage(1);
    setError('');
    closePairDialog();
  }

  const disconnect = useCallback((message = '') => {
    if (!currentAuth.current) return;
    currentAuth.current = {};
    sessionStorage.removeItem('couch-code');
    localStorage.removeItem('couch-device-token');
    clearCaches();
    setAuth(currentAuth.current); setComputer(''); setDeviceStatus(null); setLibraryAvailable(false); setReconnecting(false);
    setItems([]); setInbox([]); setSuggestions([]); setCodeInput(''); setRemember(false); setPairError(message); setPairOpen(Boolean(message));
    // An expired sign-in keeps the page so connecting again returns to it.
    if (!message) navigate('discover');
  }, [clearCaches, navigate]);

  const api = useCallback(async (path, options = {}, credentials = currentAuth.current) => {
    const startedWith = currentAuth.current;
    const header = credentials.guestToken ? { 'X-Guest-Token': credentials.guestToken } : credentials.token ? { 'X-Device-Token': credentials.token } : { 'X-Pairing-Code': credentials.pairingCode || '' };
    const response = await fetch(`/api${path}`, { ...options, headers: { 'Content-Type': 'application/json', ...header, ...options.headers } });
    const data = response.status === 401 ? await response.json().catch(() => ({})) : await response.json();
    if (!currentAuth.current) throw new DOMException('Session closed', 'AbortError');
    if (response.status === 401 && startedWith === currentAuth.current && !options.signal?.aborted) {
      if (credentials.guestToken) {
        clearGuest();
        setGuestRevoked(true);
      } else disconnect(data.error || 'Enter the connection code from your computer.');
    }
    if (!response.ok) {
      const error = new Error(data.error || 'Something went wrong. Please try again.');
      error.code = data.code;
      error.status = response.status;
      throw error;
    }
    return data;
  }, [disconnect]);

  useEffect(() => {
    if (!code) return;
    let active = true;
    const controller = new AbortController();
    async function checkConnection() {
      try {
        const data = await api('/status', { signal: AbortSignal.any([controller.signal, AbortSignal.timeout(5000)]) });
        if (active && currentAuth.current === auth) {
          setDeviceStatus(data); setLibraryAvailable(data.libraryIndexAvailable === true);
          setReconnecting(false); setComputer(data.name); setCanManageFolders(data.canManageFolders === true);
          setEngineReady(data.torrentEngineReady === true);
          setEngineError(data.torrentEngineError || 'Downloads are unavailable. Restart Couch Cue on your computer and try again.');
        }
      } catch { if (active && currentAuth.current === auth) setReconnecting(true); }
    }
    function onVisibility() { if (!document.hidden && active) checkConnection(); }
    checkConnection();
    const timer = setInterval(() => { if (!document.hidden) checkConnection(); }, 10000);
    document.addEventListener('visibilitychange', onVisibility);
    return () => { active = false; document.removeEventListener('visibilitychange', onVisibility); controller.abort(); clearInterval(timer); };
  }, [api, auth, code]);

  // Discover catalog: starts in parallel with /api/status on initial load and caches completed pages across view/tab switches.
  useEffect(() => {
    if (!code || !canBrowse || view !== 'discover') return;
    const catalogKey = JSON.stringify([code, searchQuery, kind, sort, filters]);
    const forceRefresh = catalogRefresh !== lastCatalogRefresh.current;
    lastCatalogRefresh.current = catalogRefresh;
    const existing = catalogCache.current.get(catalogKey);
    const now = Date.now();

    if (!forceRefresh && existing && existing.expires > now && existing.pages.has(page)) {
      const cachedPage = existing.pages.get(page);
      if (cachedPage.complete) {
        lruSet(catalogCache.current, catalogKey, existing, CATALOG_CACHE_MAX);
        setItems(existing.items);
        setMore(existing.more);
        setPageComplete(true);
        setWarnings(existing.warnings);
        setError('');
        setLoading(false);
        return;
      }
    }

    const controller = new AbortController();
    setLoading(true); setError(''); setMore(false); setPageComplete(false);

    let entry = existing;
    if (forceRefresh && page === 1 && (!entry || entry.pages.get(1)?.complete !== false)) {
      entry = { pages: new Map(), items: [], more: false, warnings: [], expires: 0 };
      catalogCache.current.delete(catalogKey);
      setItems([]); setWarnings([]);
    } else if (!entry || (page === 1 && entry.pages.get(1)?.complete !== false)) {
      entry = { pages: new Map(), items: [], more: false, warnings: [], expires: 0 };
      setItems([]); setWarnings([]);
    } else {
      // Preserve existing pages while loading page 2+ or retrying an incomplete page.
      setItems(entry.items);
    }

    const url = `/search?${new URLSearchParams({ q: searchQuery, kind, sort, page, ...filters })}`;
    api(url, { signal: controller.signal }).then(data => {
      if (controller.signal.aborted) return;
      const pages = entry.pages;
      // Keep the healthy provider's titles when retrying an incomplete page.
      const previousPage = pages.get(page);
      const retained = previousPage?.complete === false ? previousPage.items : [];
      const complete = data.pageComplete !== false;
      pages.set(page, { complete, items: [...new Map([...retained, ...data.items].map(item => [keyOf(item), item])).values()] });
      const accumulated = [...new Map([...pages.entries()].sort(([a], [b]) => a - b).flatMap(([, result]) => result.items).map(item => [keyOf(item), item])).values()];
      if (sort === 'rating' || sort === 'newest') {
        const field = sort === 'rating' ? 'rating' : 'year';
        accumulated.sort((a, b) => (Number(b[field]) || 0) - (Number(a[field]) || 0));
      }
      const nextMore = Boolean(data.hasMore);
      const nextWarnings = data.warnings || [];
      entry.items = accumulated;
      entry.more = nextMore;
      entry.warnings = nextWarnings;
      entry.expires = complete ? Date.now() + CATALOG_CACHE_TTL_MS : 0;
      if (complete) lruSet(catalogCache.current, catalogKey, entry, CATALOG_CACHE_MAX);
      else catalogCache.current.set(catalogKey, entry);
      setItems(accumulated);
      setMore(nextMore); setPageComplete(complete); setWarnings(nextWarnings);
    }).catch(err => { if (!controller.signal.aborted && err.name !== 'AbortError') setError(err.message); }).finally(() => { if (!controller.signal.aborted) setLoading(false); });
    return () => controller.abort();
  }, [api, code, canBrowse, view, searchQuery, kind, sort, page, catalogRefresh, filters]);

  // Inbox view: always fetches fresh server state.
  useEffect(() => {
    if (!code || !computer || view !== 'inbox') return;
    const controller = new AbortController();
    setLoading(true); setError(''); setWarnings([]);
    api('/inbox', { signal: controller.signal }).then(data => {
      if (controller.signal.aborted) return;
      const pending = data.suggestions || [];
      setInbox(data.items);
      setSuggestions(pending);
      setDeviceStatus(status => ({ ...status, pendingSuggestionsCount: pending.length }));
    }).catch(err => { if (!controller.signal.aborted && err.name !== 'AbortError') setError(err.message); }).finally(() => { if (!controller.signal.aborted) setLoading(false); });
    return () => controller.abort();
  }, [api, code, computer, view, inboxRefresh]);

  useEffect(() => {
    if (selected?.kind !== 'tv') return;
    const cacheKey = `${code}|${selected.id}`;
    if (seasonRetry === 0 && seasonsCache.current.has(cacheKey)) {
      setSeasons(seasonsCache.current.get(cacheKey));
      setSeasonsLoading(false);
      setSeasonError('');
      return;
    }
    const controller = new AbortController();
    setSeasonsLoading(true); setSeasonError('');
    api(`/seasons?showId=${encodeURIComponent(selected.id)}`, { signal: controller.signal }).then(data => {
      if (controller.signal.aborted) return;
      lruSet(seasonsCache.current, cacheKey, data.items, META_CACHE_MAX);
      setSeasons(data.items);
    }).catch(err => { if (err.name !== 'AbortError') setSeasonError(err.message); }).finally(() => {
      if (!controller.signal.aborted) setSeasonsLoading(false);
    });
    return () => controller.abort();
  }, [api, selected?.id, selected?.kind, selected?.source, code, seasonRetry]);

  useEffect(() => {
    if (selected?.kind !== 'movie' || selected.source !== 'tmdb') return;
    const cacheKey = `${code}|tmdb|movie|${selected.id}`;
    const key = keyOf(selected);
    const cached = detailsCache.current.get(cacheKey);
    if (cached) {
      setSelected(current => current && keyOf(current) === key ? { ...current, ...cached } : current);
      return;
    }
    const controller = new AbortController();
    const params = new URLSearchParams({ source: 'tmdb', kind: 'movie', id: selected.id });
    api(`/details?${params}`, { signal: controller.signal }).then(item => {
      if (controller.signal.aborted) return;
      lruSet(detailsCache.current, cacheKey, item, META_CACHE_MAX);
      setSelected(current => current && keyOf(current) === key ? { ...current, ...item } : current);
    }).catch(() => {});
    return () => controller.abort();
  }, [api, selected?.id, selected?.kind, selected?.source, code]);

  async function pair(e) {
    e.preventDefault(); e.currentTarget.elements.namedItem('pair-code')?.blur(); setPairError(''); setPairing(true);
    try {
      let credentials = { pairingCode: codeInput.trim() };
      if (remember) {
        const result = await api('/devices/pair', { method: 'POST', body: JSON.stringify({ label }) }, credentials);
        if (!result.token) throw new Error('Could not remember this device. Try again.');
        credentials = { token: result.token };
      }
      const data = await api('/status', {}, credentials);
      if (remember) {
        localStorage.setItem('couch-device-token', credentials.token);
        sessionStorage.removeItem('couch-code');
      } else {
        sessionStorage.setItem('couch-code', credentials.pairingCode);
        localStorage.removeItem('couch-device-token');
      }
      clearCaches();
      currentAuth.current = credentials;
      setDeviceStatus(data); setAuth(credentials); setRemember(false);
      setCanManageFolders(data.canManageFolders === true); setEngineReady(data.torrentEngineReady === true); setEngineError(data.torrentEngineError || 'Downloads are unavailable. Restart Couch Cue on your computer and try again.');
      setLibraryAvailable(data.libraryIndexAvailable === true);
      setComputer(data.name); setReconnecting(false); setPairOpen(false); setCodeInput('');
    } catch (err) { setPairError(err.message); }
    finally { setPairing(false); }
  }
  async function forget() {
    await api('/devices/forget', { method: 'POST', body: '{}' });
    disconnect();
  }

  const openItem = useCallback(item => {
    setApproval('');
    setSelected(item); setSeasons([]); setSeasonId(item.season?.id || ''); setSeasonError('');
    setSeasonRetry(0); setSeasonsLoading(item.kind === 'tv'); setSent(false); setSendError('');
    setSendWarning(item.handlerWarning || ''); sendId.current = requestId();
  }, []);
  function changeSeason(value) { setSeasonId(value); setSent(false); setSendError(''); setSendWarning(''); sendId.current = requestId(); }
  async function send() {
    setSending(true); setSendError('');
    try {
      const result = await api(isGuest ? '/suggestions' : '/selections', { method: 'POST', body: JSON.stringify({ ...(isGuest ? { suggestedBy: guestName } : {}), source: selected.source, kind: selected.kind, id: selected.id, requestId: sendId.current, ...(selected.kind === 'tv' && seasonId ? { seasonId } : {}) }) });
      if (isGuest) {
        setSent(result.alreadyPending ? 'Already waiting in the inbox.' : 'Suggested for approval.');
        return;
      }
      setSent(true); setInboxRefresh(r => r + 1); setSendWarning(result.handlerWarning || '');
    } catch (err) { setSendError(err.message); }
    finally { setSending(false); }
  }
  const removeSaved = useCallback(async item => {
    setRemovingReceipt(item.receiptId); setInboxMessage(''); setInboxError('');
    try {
      const result = await api('/inbox/remove', { method: 'POST', body: JSON.stringify({ receiptId: item.receiptId }) });
      if (result.stale) {
        setInboxMessage('This entry was saved again on another device. The list has been refreshed; review it before removing.');
        setInboxRefresh(r => r + 1);
        return;
      }
      setInbox(entries => entries.filter(entry => entry.receiptId !== item.receiptId));
      setInboxMessage(`${item.title}${item.season ? ` — ${seasonLabel(item.season)}` : ''} removed from Inbox.`);
      setInboxRefresh(r => r + 1);
    } catch (err) { setInboxError(err.message); }
    finally { setRemovingReceipt(''); }
  }, [api]);
  function changeView(value) { if (!connected) return; navigate(value); setPage(1); setError(''); }
  function finishReview(item, message, downloaded = false) {
    setSuggestions(entries => entries.filter(entry => entry.suggestionId !== item.suggestionId));
    setDeviceStatus(status => ({ ...status, pendingSuggestionsCount: Math.max(0, (status?.pendingSuggestionsCount || 0) - 1) }));
    setInboxMessage(message);
    setInboxError('');
    setSendError('');
    setInboxRefresh(r => r + 1);
    if (downloaded) setApproval('approved');
    else closeReview();
  }

  const restoreInboxFocus = useRef(false);
  useEffect(() => {
    if (selected || !restoreInboxFocus.current) return;
    restoreInboxFocus.current = false;
    inboxHeading.current?.focus();
  }, [selected, suggestions]);

  function closeReview() {
    restoreInboxFocus.current = true;
    setSelected(null);
    setApproval('');
  }

  function closeTitle() {
    if (sending || downloadSending) return false;
    if (approval === 'approved') closeReview();
    else {
      if (approval === 'retry') setInboxRefresh(r => r + 1);
      setSelected(null);
      setApproval('');
    }
    return true;
  }
  const selectedRef = selected && view === 'discover' ? titleRef(selected) : '';
  useTitleHistory(Boolean(connected && selected), selectedRef, closeTitle);

  // Open the title named in the URL. Titles picked in the app are already selected.
  useEffect(() => {
    setTitleError('');
    const wanted = linkedTitle();
    if (!wanted || wanted === selectedRef || !connected || !canBrowse) return;
    const reference = parseTitleRef(wanted);
    const controller = new AbortController();
    api(`/details?${new URLSearchParams(reference)}`, { signal: controller.signal }).then(item => {
      if (controller.signal.aborted) return;
      if (reference.source === 'tmdb') lruSet(detailsCache.current, `${code}|tmdb|movie|${reference.id}`, item, META_CACHE_MAX);
      openItem({ ...item, ...reference });
    }).catch(err => { if (!controller.signal.aborted) setTitleError(err.message); });
    return () => controller.abort();
  }, [api, code, connected, canBrowse, routeTitle, selectedRef, titleRetry, openItem]);

  function alreadyReviewed(item) {
    finishReview(item, 'This suggestion was already reviewed. The inbox has been refreshed.');
  }

  async function review(item, action) {
    if (sending || downloadSending) return;
    const { suggestionId, title, suggestedBy } = item;
    const deny = action === 'deny';
    const save = action === 'save';
    setSending(true);
    setSendError('');
    setInboxError('');
    setInboxMessage('');
    try {
      await api(deny ? '/suggestions/deny' : '/suggestions/approve', {
        method: 'POST',
        body: JSON.stringify({
          suggestionId, ...(!deny && { saveToInbox: save }),
          ...(save && item.kind === 'tv' ? { seasonId: seasonId || null } : {})
        })
      });
      if (action === 'download') finishReview(item, 'Approved and added to downloads.', true);
      else finishReview(item, deny ? `${title} suggestion from ${suggestedBy} denied.` : `${title} approved and saved for later.`);
    } catch (err) {
      if (err.status === 404 || err.status === 409 || err.code === 'suggestion_already_decided') {
        alreadyReviewed(item);
        return;
      }
      if (action === 'download') {
        setApproval('retry');
        setSendError('Download queued. Approval failed. Retry approval without starting another download.');
      } else if (selected) setSendError(err.message);
      else setInboxError(err.message);
    } finally { setSending(false); }
  }

  const openSettings = useCallback((initialScreen = 'root') => {
    if (isGuest) return;
    setSelected(null); navigate('options', typeof initialScreen === 'string' ? initialScreen : 'root');
  }, [isGuest, navigate]);
  const list = view === 'inbox' ? inbox : items;
  const isInbox = view === 'inbox';
  const libraryCode = connected && libraryAvailable ? code : '';
  const matchList = useMemo(() => isInbox ? [...new Map([...suggestions, ...inbox].map(item => [keyOf(item), item])).values()] : view === 'discover' ? items : null,
    [isInbox, suggestions, inbox, view, items]);
  const matches = useLibraryMatches(api, matchList, libraryCode);
  const detailList = useMemo(() => selected ? [selected] : null, [selected]);
  const detailMatches = useLibraryMatches(api, detailList, libraryCode);
  const detailMatch = selected && detailMatches[keyOf(selected)];
  const chosenSeason = seasons.find(s => s.id === seasonId) || (seasonId && selected?.season);

  useEffect(() => {
    const name = selected?.title || { inbox: 'Inbox', torrents: 'Downloads', options: 'Settings' }[view];
    document.title = name ? `${name} · Couch Cue` : 'Couch Cue · Find it. Send it. Settle in.';
  }, [view, selected?.title]);

  const pending = deviceStatus?.pendingSuggestionsCount || 0;
  const badge = pending > 0 && <span className="nav-badge">{pending}</span>;

  if (isGuest && (guestRevoked || !connected || !guestName)) return <main>
    <section className="guest-entry connect-empty">
      {guestRevoked ? <>
        <p role="alert">This suggestion link is no longer active. Ask the host for a new link.</p>
        <button className="secondary" onClick={leaveGuest}>Connect computer</button>
      </> : !connected ? <p role="status">{reconnecting ? 'Couldn’t reach the computer. Trying again…' : 'Connecting…'}</p>
        : <GuestName computer={computer} onSave={saveName}/>}
    </section>
  </main>;

  return <>
    <header className="header"><a href={connected ? "/" : undefined} className="brand" aria-label="Couch Cue home"><img className="brand-icon" src="/couch-cue.svg" width="37" height="37" alt=""/>Couch<span className="brand-light">Cue</span><span className="brand-dot">®</span></a><nav aria-label="Main navigation"><button disabled={!connected} aria-current={view === 'discover' ? 'page' : undefined} className={view === 'discover' ? 'nav-active' : ''} onClick={() => changeView('discover')}>Discover</button>{!isGuest && <><button disabled={!connected} aria-current={view === 'inbox' ? 'page' : undefined} className={view === 'inbox' ? 'nav-active' : ''} onClick={() => changeView('inbox')}><Icon name="inbox" size={17}/>Inbox{badge}</button><button disabled={!connected} aria-current={view === 'torrents' ? 'page' : undefined} className={view === 'torrents' ? 'nav-active' : ''} onClick={() => changeView('torrents')}><Icon name="download" size={17}/>Downloads</button><button disabled={!connected} aria-current={view === 'options' ? 'page' : undefined} className={view === 'options' ? 'nav-active' : ''} onClick={() => changeView('options')}>Settings</button></>}</nav>
      <div className="header-actions">
        {isGuest ? <button className="connection connected guest-badge" onClick={() => setEditingName(true)}>
          <span className="status-dot"/><span>Suggesting as {guestName}</span>
        </button> : <button className={`connection ${computer && !reconnecting ? 'connected' : ''}`} onClick={() => { setPairError(''); setPairOpen(true); }}><span className="status-dot"/><span>{reconnecting ? 'Reconnecting…' : computer ? 'Computer connected' : 'Connect computer'}</span><Icon name="computer" size={17}/></button>}<button type="button" className="theme-toggle" aria-label="Dark mode" aria-pressed={isDark} title={isDark ? 'Switch to light mode' : 'Switch to dark mode'} onClick={toggleTheme}><Icon name={isDark ? 'sun' : 'moon'} size={17}/></button></div></header>
    <main>
      {reconnecting && !selected && <div className="notice" role="status">Reconnecting… Your place is saved. Retrying automatically.</div>}
      {!connected ? <div className="empty connect-empty"><span className="empty-icon"><Icon name="computer" size={32}/></span><h3>Connect to your computer</h3><p>Enter your computer’s connection code to browse movies and series and manage downloads.</p><button className="primary" onClick={() => { setPairError(''); setPairOpen(true); }}>Enter connection code <Icon name="arrow" size={18}/></button></div> : view === 'options' ? <OptionsPage requestedScreen={settingsScreen} onScreenChange={screen => navigate('options', screen)} showAdvanced={showAdvanced} toggleAdvanced={toggleAdvanced} api={api} canManageFolders={canManageFolders} onIntegrationsChanged={clearCaches} deviceStatus={deviceStatus} computer={computer} themeMode={themeMode} onThemeModeChange={setThemeMode} onForget={forget} onDisconnect={disconnect} onOpenInbox={() => changeView('inbox')}/> : view === 'torrents' ? <DownloadsPage showAdvanced={showAdvanced} api={api} canManageFolders={canManageFolders} code={code} configured={engineReady} engineError={engineError}/> : <>
      {view === 'discover' ? <>
        <form className="search" onSubmit={e => { e.preventDefault(); searchRef.current?.blur(); changeCatalog({ searchQuery: query.trim() }); setPage(1); setCatalogRefresh(r => r + 1); }}><Icon name="search" size={23}/><input ref={searchRef} value={query} onChange={e => setQuery(e.target.value)} placeholder="Search movies and TV shows…" aria-label="Search movies and TV shows" enterKeyHint="search" maxLength={200}/>{query && <button type="button" className="icon-button" aria-label="Clear search" onClick={() => { setQuery(''); changeCatalog({ searchQuery: '' }); }}><Icon name="close" size={17}/></button>}<button className="search-submit" aria-label="Search">Search<Icon name="arrow" size={18}/></button></form>
        <div className="catalog-toolbar"><div className="tabs" role="group" aria-label="Catalog type">{[['movie','Movies'],['tv','TV shows']].map(([value,label]) => <button key={value} aria-pressed={kind === value} className={kind === value ? 'active' : ''} onClick={() => changeCatalog({ kind: value, filters: { ...filters, genre: '' } })}>{label}</button>)}</div><label className="sort"><span>Sort by</span><select aria-label="Sort results" aria-describedby={sort !== 'popular' && (kind !== 'movie' || Boolean(searchQuery)) ? 'catalog-sort-scope' : undefined} value={sort} onChange={e => changeCatalog({ sort: e.target.value }, { replace: true })}><option value="popular">Catalog order</option><option value="rating">{kind === 'movie' && !searchQuery ? 'Top rated' : 'Rating (loaded)'}</option><option value="newest">{kind === 'movie' && !searchQuery ? 'Newest release' : 'Year (loaded)'}</option></select></label></div>
        <div className="catalog-filters">
          <button type="button" className="secondary" aria-expanded={filtersOpen} aria-controls="catalog-filter-fields" onClick={() => setFiltersOpen(open => !open)}>Filters{filtersActive ? ' · Active' : ''}</button>
          {filtersActive && <button type="button" className="text-button" onClick={() => { changeCatalog({ filters: noFilters }, { replace: true }); setPage(1); setCatalogRefresh(r => r + 1); }}>Clear filters</button>}
          {filtersOpen && <div id="catalog-filter-fields" className="catalog-filter-fields">
            <label>Genre<select value={filters.genre} onChange={e => updateFilter('genre', e.target.value)}><option value="">All genres</option>{genres[kind].map(genre => <option key={genre}>{genre}</option>)}</select></label>
            <label>From year<select value={filters.yearFrom} onChange={e => updateFilter('yearFrom', e.target.value)}><option value="">Any year</option>{years.filter(year => !filters.yearTo || year <= Number(filters.yearTo)).map(year => <option key={year} value={year}>{year}</option>)}</select></label>
            <label>To year<select value={filters.yearTo} onChange={e => updateFilter('yearTo', e.target.value)}><option value="">Any year</option>{years.filter(year => !filters.yearFrom || year >= Number(filters.yearFrom)).map(year => <option key={year} value={year}>{year}</option>)}</select></label>
            <label>Minimum rating<select value={filters.minRating} onChange={e => updateFilter('minRating', e.target.value)}><option value="">Any rating</option>{ratings.map(rating => <option key={rating} value={rating}>{rating}+</option>)}</select></label>
          </div>}
          {filtersActive && <p className="catalog-filter-note">{kind === 'movie' && !searchQuery ? 'Filters apply across TMDB discovery when available; other catalogs filter loaded pages.' : 'Filters apply to returned results. Explore more pages when available to find more matches.'} Titles missing a selected value are excluded.</p>}
        </div>
        {searchQuery && <div className="section-heading"><h2>Results for “{searchQuery}”</h2></div>}
        {sort !== 'popular' && (kind !== 'movie' || Boolean(searchQuery)) && <p id="catalog-sort-scope" className="catalog-sort-note" style={{ fontSize: 12, lineHeight: 1.6, margin: '-8px 0 22px' }}>{kind === 'movie' ? 'Movie search results are sorted within the results loaded so far. Load more to compare more titles.' : 'TV titles are sorted within the results loaded so far. Load more to compare more titles.'}</p>}
      </> : <section className="inbox-header">
        <div className="inbox-header-row">
          <div className="inbox-header-title">
            <h1 ref={inboxHeading} tabIndex={-1}>Inbox</h1>
            {(loading || suggestions.length > 0 || inbox.length > 0) && <p className="inbox-summary">{loading && !suggestions.length && !inbox.length ? 'Loading…' : [
              suggestions.length > 0 ? `${suggestions.length} ${suggestions.length === 1 ? 'suggestion' : 'suggestions'}` : '',
              inbox.length > 0 ? `${inbox.length} saved` : '',
            ].filter(Boolean).join(' · ')}</p>}
          </div>
          <div className="inbox-header-actions">
            {deviceStatus?.guestInvitesAvailable === true && <CreateSuggestionLink api={api} Dialog={Dialog} onManageLinks={() => openSettings('access')}/>}
            <button type="button" className="secondary inbox-refresh" aria-label="Refresh inbox" title="Refresh" disabled={loading || Boolean(removingReceipt)} onClick={() => setInboxRefresh(r => r + 1)}><Icon name="refresh" size={17}/></button>
          </div>
        </div>
        {inboxMessage && <p className="inbox-status" role="status">{inboxMessage}</p>}
        {inboxError && <p className="error-text inbox-alert" role="alert">{inboxError}</p>}
      </section>}
      <>
        {warnings.length > 0 && <div className="notice" role="status">{warnings.join(' ')} {view === 'discover' && !pageComplete && 'Retry this page to load the missing titles before exploring more.'} <button disabled={loading} onClick={() => setCatalogRefresh(r => r + 1)}>Retry</button> {!isGuest && <button onClick={openSettings}>Open settings</button>}</div>}
        {titleError && <div className="notice error" role="alert">Couldn’t open the linked title. {titleError} <button onClick={() => setTitleRetry(r => r + 1)}>Try again</button> <button onClick={leaveTitle}>Dismiss</button></div>}
        {error && <div className="notice error" role="alert">{error} <button onClick={() => view === 'inbox' ? setInboxRefresh(r => r + 1) : setCatalogRefresh(r => r + 1)}>Try again</button></div>}
        {isInbox && suggestions.length > 0 && <section className="suggestions-section" aria-label="Pending suggestions">
          <div className="inbox-section-head"><h2>Suggestions <span className="inbox-count is-accent">{suggestions.length}</span></h2></div>
          <div className="suggestion-list">
            {suggestions.map(item => {
              const tag = item.season
                ? seasonLabel(item.season)
                : item.kind === 'tv'
                  ? `Series${item.year ? ` · ${item.year}` : ''}`
                  : `Film${item.year ? ` · ${item.year}` : ''}`;
              return <article className="suggestion-row" key={item.suggestionId}>
                <button type="button" className="suggestion-open" onClick={() => openItem(item)}>
                  <div className="suggestion-thumb"><Poster item={item} variant="card"/></div>
                  <div className="suggestion-info">
                    <div className="suggestion-title-line">
                      <h3>{item.title}</h3>
                      <span className="suggestion-tag">{tag}</span>
                      <LibraryBadge match={matches[keyOf(item)]}/>
                    </div>
                    <p className="suggestion-meta">
                      Suggested by <strong>{item.suggestedBy}</strong>
                      {item.suggestedAt && <> · {formatShortDate(item.suggestedAt, { relative: true })}</>}
                      {item.rating > 0 && <> · ★ {Number(item.rating).toFixed(1)}</>}
                    </p>
                  </div>
                </button>
                <div className="suggestion-actions">
                  <button className="primary" disabled={sending} aria-label={`Approve ${item.title} suggested by ${item.suggestedBy}`} onClick={() => openItem(item)}>Approve</button>
                  <button className="secondary" disabled={sending} aria-label={`Deny ${item.title} suggested by ${item.suggestedBy}`} onClick={() => review(item, 'deny')}>Deny</button>
                </div>
              </article>;
            })}
          </div>
        </section>}
        {isInbox && inbox.length > 0 && <div className="inbox-section-head"><h2>Saved <span className="inbox-count">{inbox.length}</span></h2></div>}
        <CatalogGrid list={list} matches={matches} loading={loading} page={page} isInbox={isInbox} onOpen={openItem} onRemove={removeSaved} removingReceipt={removingReceipt}/>
        {!loading && !error && list.length === 0 && (!isInbox || !suggestions.length) && <div className="empty"><Icon name={view === 'inbox' ? 'inbox' : 'search'} size={32}/><h3>{view === 'inbox' ? 'Inbox is empty.' : 'No titles found.'}</h3><p>{view === 'inbox' ? 'Save titles from Discover or share a Wi-Fi link for suggestions.' : filtersActive ? (more ? 'No matches on the pages loaded so far. Explore more or change your filters.' : 'Try changing or clearing your filters.') : 'Try another title or switch between movies and TV shows.'}</p></div>}
        {view === 'discover' && more && !error && <div className="load-more"><button className="secondary" disabled={loading || !pageComplete} onClick={() => { if (!loading && pageComplete) setPage(p => p + 1); }}>{loading ? 'Finding more…' : 'Explore more'}<Icon name="arrow" size={18}/></button></div>}
      </>
      </>}
    </main>
    <footer><span className="footer-brand">CouchCue</span><a className="footer-github" href="https://github.com/GMarsh0218/CouchCue" target="_blank" rel="noreferrer" aria-label="CouchCue on GitHub" title="CouchCue on GitHub"><Icon name="github" size={22}/></a></footer>
    {!isGuest && <div className="mobile-nav"><button disabled={!connected} aria-current={view === 'discover' ? 'page' : undefined} className={view === 'discover' ? 'active' : ''} onClick={() => { changeView('discover'); window.scrollTo({top: 0, behavior: 'smooth'}); }}><Icon name="search"/>Discover</button><button disabled={!connected} aria-current={view === 'inbox' ? 'page' : undefined} className={view === 'inbox' ? 'active' : ''} onClick={() => changeView('inbox')}><Icon name="inbox"/>Inbox{badge}</button><button disabled={!connected} aria-current={view === 'torrents' ? 'page' : undefined} className={view === 'torrents' ? 'active' : ''} onClick={() => changeView('torrents')}><Icon name="download"/>Downloads</button><button disabled={!connected} aria-current={view === 'options' ? 'page' : undefined} className={view === 'options' ? 'active' : ''} onClick={() => changeView('options')}><Icon name="computer"/>Settings</button></div>}
    {editingName && <Dialog label="Guest name" onClose={() => setEditingName(false)}>
      <GuestName computer={computer} name={guestName} onSave={saveName}/>
    </Dialog>}

    {pairOpen && <Dialog onClose={closePairDialog} label="Connect your computer"><span className="dialog-symbol"><Icon name="computer" size={32}/></span><h2>{computer ? 'Computer connected' : 'Connect to your computer'}</h2><p>Enter the connection code shown in Couch Cue on your computer. Keep both devices on the same Wi-Fi network.</p>{computer && <div className="paired-note"><span className="status-dot"/> Connected to <b>{computer}</b></div>}
      {auth.token && computer ? <p className="device-label">{deviceStatus?.currentDevice?.label}</p> :
        <form onSubmit={pair}>
          <label htmlFor="pair-code">Connection code</label>
          <input id="pair-code" autoComplete="off" autoCapitalize="none" spellCheck="false" value={codeInput} onChange={e => setCodeInput(e.target.value)} placeholder="Enter connection code" required/>
          <label className="remember-device"><input type="checkbox" checked={remember} onChange={e => setRemember(e.target.checked)}/>Remember this device</label>
          {remember ? <>
            <label htmlFor="device-name">Device name</label>
            <input id="device-name" maxLength={60} value={label} onChange={e => setLabel(e.target.value)} placeholder="Paired device"/>
            <small>Only use this on a private device. This browser will stay connected.</small>
          </> : <small>This browser remembers the code until the session ends.</small>}
          <button className="primary full" disabled={pairing}>{pairing ? 'Connecting…' : 'Connect'}<Icon name="arrow" size={18}/></button>
        </form>}
      {pairError && <p className="error-text" role="alert">{pairError}</p>}
      {computer && <button className="disconnect" disabled={pairing} onClick={() => auth.token ? forget().catch(err => setPairError(err.message)) : disconnect()}>
        {auth.token ? 'Forget this device' : 'Disconnect this browser'}
      </button>}
    </Dialog>}
    {connected && selected && <Dialog wide label={selected.title} onClose={closeTitle}><div className="detail-poster"><Poster item={selected} variant="detail" priority/></div><div className="detail-content">
      {selected.suggestionId && <p className="suggestion-banner">Suggested by {selected.suggestedBy}{selected.kind === 'tv' && ` · ${selected.season ? seasonLabel(selected.season) : 'All seasons'}`}</p>}
      {reconnecting && <div className="notice" role="status">Reconnecting… Your place is saved. Retrying automatically.</div>}<div className="eyebrow">{selected.kind === 'tv' ? 'TV SHOW' : 'FILM'}</div><h2>{selected.title}</h2><LibraryBadge match={detailMatch} detail/><div className="detail-meta">{selected.year || 'Year unknown'}{selected.runtime > 0 && <> · {selected.runtime} min{selected.kind === 'tv' ? ' / episode' : ''}</>}{selected.rating > 0 && <span className="detail-rating">★ {Number(selected.rating).toFixed(1)}</span>}</div><div className="genre-list">{selected.genres?.map(g => <span key={g}>{g}</span>)}</div><p className="synopsis">{selected.summary || 'The catalog hasn’t added a synopsis for this title yet.'}</p>{selected.imdbId && <a className="imdb-link" href={`https://www.imdb.com/title/${selected.imdbId}/`} target="_blank" rel="noreferrer">View on IMDb ↗</a>}{selected.kind === 'tv' && <div className="season-picker">
  <label htmlFor="season-select">Choose a season</label>
  <select id="season-select" value={seasonId} disabled={seasonsLoading || sending || downloadSending || Boolean(approval)} onChange={e => changeSeason(e.target.value)}>
    <option value="">All seasons</option>
    {seasonId && !seasons.some(s => s.id === seasonId) && <option value={seasonId}>{selected.season ? seasonLabel(selected.season) : 'Selected season'}</option>}
    {seasons.map(season => <option key={season.id} value={season.id}>{seasonLabel(season)}{season.episodeCount != null ? ` · ${season.episodeCount} episodes` : ''}</option>)}
  </select>
  {chosenSeason && detailMatch?.seasons?.includes(chosenSeason.number) && <small role="status">{seasonLabel(chosenSeason)} is in your library.</small>}
  {seasonsLoading && <small role="status">Loading seasons…</small>}
  {seasonError && <div className="error-text" role="alert">Could not load seasons. <button className="season-retry" onClick={() => setSeasonRetry(r => r + 1)}>Try again</button></div>}
  {!seasonsLoading && !seasonError && seasons.length === 0 && <small>No individual seasons are listed for this show yet.</small>}
</div>}
      {isGuest ? <div className="send-box">
        <button className="primary full" disabled={sending || Boolean(sent) || seasonsLoading} onClick={send}>
          {sent || (sending ? 'Sending suggestion…' : selected.kind === 'movie' ? 'Suggest movie' : chosenSeason ? `Suggest ${seasonLabel(chosenSeason)}` : 'Suggest TV show')}
        </button>
        <small>Sends this suggestion to {computer} for approval. Suggestions do not start a download.</small>
        {sendError && <p className="error-text" role="alert">{sendError}</p>}
      </div> : <>
        <ReleasePicker suggestionId={selected.suggestionId} disabled={sending || Boolean(approval)}
          onSuggestionConflict={() => alreadyReviewed(selected)}
          onDownloaded={selected.suggestionId ? result => {
            if (result.suggestionApproved === true) finishReview(selected, 'Approved and added to downloads.', true);
            else if (result.suggestionApproved === undefined) review(selected, 'download');
            else {
              setApproval('retry');
              setSendError('Download queued, but this suggestion could not be marked approved. Retry approval or close to refresh your inbox.');
            }
          } : undefined}
          key={`${keyOf(selected)}-${seasonId}`} api={api} code={code} releasesCache={releasesCache} item={selected} seasonId={seasonId} seasons={seasons} seasonsLoading={seasonsLoading} engineReady={engineReady} engineError={engineError} downloadSending={downloadSending} setDownloadSending={setDownloadSending} openSettings={openSettings} showAdvanced={showAdvanced}/>
        {selected.suggestionId ? <div className="send-box">
          {approval === 'approved' ? <p role="status">Approved and added to downloads.</p>
            : approval === 'retry' ? <button className="secondary full" disabled={sending} onClick={() => review(selected, 'download')}>Retry approval</button>
              : <>
                <button className="secondary full" disabled={sending || downloadSending} onClick={() => review(selected, 'save')}>{selected.kind === 'tv' && chosenSeason ? `Approve and save ${seasonLabel(chosenSeason)} for later` : 'Approve and save for later'}</button>
                <button className="disconnect" disabled={sending || downloadSending} onClick={() => review(selected, 'deny')}>Deny suggestion</button>
              </>}
          {sendError && <p className="error-text" role="alert">{sendError}</p>}
        </div> : <div className="send-box"><button className="secondary full" disabled={(selected.kind === 'movie' && selected.receiptId && (selected.source === 'yts' || !selected.source)) || sending || sent || downloadSending || (selected.kind === 'tv' && (seasonsLoading || (seasonId && !seasons.some(s => s.id === seasonId))))} onClick={send}><Icon name={sent ? 'check' : 'inbox'} size={19}/>{sent ? 'Saved to inbox.' : sending ? 'Saving…' : 'Save to inbox'}</button>{selected.kind === 'movie' && selected.receiptId && (selected.source === 'yts' || !selected.source) && <p>To save this movie again, find its current listing in Discover.</p>}<small>Saves to Inbox for later without downloading. Keeps the newest 50.</small>{sendError && <p className="error-text" role="alert">{sendError}</p>}{sendWarning && <p className="error-text" role="status">{sendWarning}</p>}</div>}
      </>}
    </div></Dialog>}
  </>;
}
createRoot(document.getElementById('root')).render(<App/>);
