import React, { useEffect, useRef, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { createPortal } from 'react-dom';
import './style.css';
import { OptionsPage, MoveTorrent } from './FolderOptions';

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
};
function Icon({ name, size = 20, ...props }) { return <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" {...props}><path d={paths[name]} /></svg>; }
const keyOf = item => `${item.kind}-${item.id}`;
const seasonLabel = season => season.number === 0 ? 'Specials' : season.number != null ? `Season ${season.number}` : season.name || 'Unnumbered season';
const requestId = () => Array.from(crypto.getRandomValues(new Uint8Array(16)), x => x.toString(16).padStart(2, '0')).join('');

function Dialog({ children, onClose, label, wide = false }) {
  const ref = useRef();
  const closeRef = useRef(onClose);
  closeRef.current = onClose;
  useEffect(() => {
    const dialog = ref.current;
    const overlay = dialog.parentElement;
    const previous = document.activeElement;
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
      if (!dialog.contains(active) || active.matches(':disabled') || active.closest('[hidden], [inert]') || !active.getClientRects().length) focusFirst();
    };
    focusFirst();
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
    const observer = new MutationObserver(repairFocus);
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

function Poster({ item }) {
  const [failed, setFailed] = useState(false);
  return item.poster && !failed ? <img src={item.poster} alt="" loading="lazy" onError={() => setFailed(true)} /> : <div className="poster-fallback"><Icon name={item.kind === 'tv' ? 'tv' : 'film'} size={40}/><span>{item.title}</span></div>;
}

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
function DownloadsPage({ api, code, configured, engineError, canManageFolders }) {
  const [removingId, setRemovingId] = useState(null);
  const [removeError, setRemoveError] = useState('');
  const removalBusy = useRef(false);
  const [movingTorrent, setMovingTorrent] = useState(null);
  const [moveMessage, setMoveMessage] = useState('');
  const [actionId, setActionId] = useState(null);
  const actionBusy = useRef(false);
  const [items, setItems] = useState([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');
  const [updated, setUpdated] = useState(null);
  const [refresh, setRefresh] = useState(0);
  const [filter, setFilter] = useState('all');
  useEffect(() => {
    if (!configured) { setLoading(false); return; }
    const controller = new AbortController();
    let timer;
    async function load() {
      setLoading(true);
      try {
        let offset = 0, total = 0, all = [];
        do {
          const data = await api(`/downloads?offset=${offset}`, { signal: controller.signal });
          all.push(...data.items); total = data.total; offset += data.items.length;
          if (!data.items.length) break;
        } while (offset < total);
        if (!controller.signal.aborted) {
          setItems([...new Map(all.map(t => [t.torrent_id, t])).values()]);
          setError(''); setUpdated(new Date());
        }
      } catch (err) { if (!controller.signal.aborted) setError(err.message); }
      finally {
        if (!controller.signal.aborted) { setLoading(false); timer = setTimeout(load, 10000); }
      }
    }
    load();
    return () => { controller.abort(); clearTimeout(timer); };
  }, [code, configured, refresh]);
  async function removeTorrent(torrent) {
    if (removalBusy.current) return;
    removalBusy.current = true;
    setRemovingId(torrent.torrent_id); setRemoveError(''); setMoveMessage('');
    try {
      const result = await api('/downloads/remove', { method: 'POST', body: JSON.stringify({ torrentId: torrent.torrent_id }) });
      setItems(current => current.filter(t => t.torrent_id !== torrent.torrent_id));
      setMoveMessage(result.message);
    } catch (err) { setRemoveError(err.message); }
    finally { removalBusy.current = false; setRemovingId(null); setRefresh(r => r + 1); }
  }
  async function changePaused(torrent) {
    if (actionBusy.current) return;
    actionBusy.current = true;
    setActionId(torrent.torrent_id); setRemoveError(''); setMoveMessage('');
    const action = torrent.state === 'Paused' ? 'resume' : 'pause';
    try {
      const result = await api(`/downloads/${action}`, { method: 'POST', body: JSON.stringify({ torrentId: torrent.torrent_id }) });
      setMoveMessage(result.message || (action === 'resume' ? 'Download resumed.' : 'Download paused.'));
      setRefresh(r => r + 1);
    } catch (err) { setRemoveError(err.message); }
    finally { actionBusy.current = false; setActionId(null); }
  }
  const active = t => Number(t.download_payload_rate) > 0 || Number(t.upload_payload_rate) > 0;
  const visible = items.filter(t => filter === 'all' || (filter === 'active' ? active(t) : t.state === filter));
  return <section className="torrents-page">
    {!configured ? <div className="empty"><Icon name="download" size={32}/><h3>Downloads are unavailable.</h3><p role="alert">{engineError}</p></div> : <>
      <div className="torrent-summary"><div><span>Downloads</span><strong>{items.length}</strong></div><div><span>Transferring</span><strong>{items.filter(active).length}</strong></div><div><span>Download speed</span><strong>{bytes(items.reduce((sum, t) => sum + (Number(t.download_payload_rate) || 0), 0))}/s</strong></div><div><span>Upload speed</span><strong>{bytes(items.reduce((sum, t) => sum + (Number(t.upload_payload_rate) || 0), 0))}/s</strong></div></div>
      <div className="torrent-toolbar"><label className="sort">Show <select aria-label="Filter torrents" value={filter} onChange={e => setFilter(e.target.value)}>{[['all','All torrents'],['active','Actively transferring'],['Downloading','Downloading'],['Seeding','Seeding'],['Paused','Paused'],['Queued','Queued'],['Error','Error']].map(([value,label]) => <option key={value} value={value}>{label}</option>)}</select></label><button className="secondary" disabled={loading} onClick={() => setRefresh(r => r + 1)}>{loading ? 'Updating…' : 'Refresh'}<Icon name="arrow" size={16}/></button></div>
      <p className="torrent-updated" role="status">{error ? 'Updates unavailable. Displayed values may be out of date.' : updated ? `Updated ${updated.toLocaleTimeString()} · Refreshes every 10 seconds` : 'Connecting to downloads…'}</p>
      {error && <div className="notice error" role="alert">{error} <button onClick={() => setRefresh(r => r + 1)}>Try again</button></div>}
      {removeError && <div className="notice error" role="alert">{removeError}</div>}
      <p role="status">{moveMessage}</p><div className="torrent-list" aria-busy={loading}>{visible.map(t => {
        const progress = Math.min(100, Math.max(0, Number(t.progress) || 0));
        return <article className="torrent-card" key={t.torrent_id}><div className="torrent-title"><h2>{t.name || 'Waiting for metadata…'}</h2><span className={`torrent-state ${t.state === 'Error' ? 'torrent-state-error' : ''}`}>{t.state || 'Unknown'}</span></div><div className="torrent-progress-label"><span>{bytes(t.total_done)} of {bytes(t.total_wanted)}</span><strong>{progress.toFixed(1)}%</strong></div><progress max="100" value={progress} aria-label={`${t.name || 'Torrent'} progress`}/><dl><div><dt>Download</dt><dd>↓ {bytes(t.download_payload_rate)}/s</dd></div><div><dt>Upload</dt><dd>↑ {bytes(t.upload_payload_rate)}/s</dd></div><div><dt>Time left</dt><dd>{t.state === 'Downloading' ? remaining(t.eta) : '—'}</dd></div><div><dt>Seeds / Peers</dt><dd>{t.num_seeds ?? '—'} / {t.num_peers ?? '—'}</dd></div><div><dt>Share ratio</dt><dd>{Number.isFinite(Number(t.ratio)) ? Number(t.ratio).toFixed(2) : '—'}</dd></div></dl>{t.error && <p className="error-text" role="alert">{t.error}</p>}{t.pause_reason && <p className="torrent-pause-reason">{{ manual: 'Paused by you.', ratio: 'Target share ratio reached.', ratio_reached: 'Target share ratio reached.', seeding_stopped: 'Sharing stopped by your preference.' }[t.pause_reason] || String(t.pause_reason).replaceAll('_', ' ')}{String(t.pause_reason).toLowerCase().includes('ratio') && ' · Resume to continue sharing beyond the target ratio.'}</p>}<p className="folder-current">{t.moving ? `Moving to ${t.moving_to || 'selected folder'}…` : t.download_location || ''}{!t.moving && t.move_completed && !t.is_finished && <> · Moves when finished to {t.move_completed_path}</>}</p><div className="torrent-actions"><button className="secondary" disabled={Boolean(t.moving) || removingId !== null || actionId !== null} onClick={() => changePaused(t)}>{actionId === t.torrent_id ? 'Updating…' : t.state === 'Paused' ? 'Resume' : 'Pause'}</button>{canManageFolders && <button className="secondary" disabled={Boolean(t.moving) || removingId !== null || actionId !== null} onClick={() => { setMoveMessage(''); setMovingTorrent(t); }}>{t.moving ? 'Moving…' : 'Move download'}</button>}<button className="secondary" disabled={Boolean(t.moving) || removingId !== null || actionId !== null} onClick={() => removeTorrent(t)}>{removingId === t.torrent_id ? 'Removing…' : 'Remove torrent (keep files)'}</button></div></article>;
      })}</div>
      {!loading && !error && visible.length === 0 && <div className="empty"><Icon name="download" size={32}/><h3>{items.length ? 'No torrents match this filter.' : 'Your download queue is empty.'}</h3><p>{items.length ? 'Choose another filter to see more torrents.' : 'Start a download from Discover to see it here.'}</p></div>}
    </>}
    {canManageFolders && movingTorrent && <MoveTorrent api={api} torrent={movingTorrent} Dialog={Dialog} onClose={() => setMovingTorrent(null)} onMoved={message => { setMoveMessage(message); setMovingTorrent(null); setRefresh(r => r + 1); }}/>}
  </section>;
}

function App() {
  const [code, setCode] = useState(() => sessionStorage.getItem('couch-code') || '');
  const [codeInput, setCodeInput] = useState('');
  const [pairOpen, setPairOpen] = useState(false);
  const [pairError, setPairError] = useState('');
  const [pairing, setPairing] = useState(false);
  const [computer, setComputer] = useState('');
  const [reconnecting, setReconnecting] = useState(false);
  const currentCode = useRef(code);
  const [view, setView] = useState('discover');
  const [query, setQuery] = useState('');
  const [searchQuery, setSearchQuery] = useState('');
  const [kind, setKind] = useState('all');
  const [sort, setSort] = useState('popular');
  const [items, setItems] = useState([]);
  const [page, setPage] = useState(1);
  const [more, setMore] = useState(false);
  const [pageComplete, setPageComplete] = useState(false);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState('');
  const [warnings, setWarnings] = useState([]);
  const [selected, setSelected] = useState(null);
  const [seasons, setSeasons] = useState([]);
  const [seasonId, setSeasonId] = useState('');
  const [seasonsLoading, setSeasonsLoading] = useState(false);
  const [seasonError, setSeasonError] = useState('');
  const [seasonRetry, setSeasonRetry] = useState(0);
  const [sending, setSending] = useState(false);
  const [sent, setSent] = useState(false);
  const [sendError, setSendError] = useState('');
  const [sendWarning, setSendWarning] = useState('');
  const [canManageFolders, setCanManageFolders] = useState(false);
  const [engineReady, setEngineReady] = useState(false);
  const [engineError, setEngineError] = useState('');
  const [torrents, setTorrents] = useState([]);
  const [torrentHash, setTorrentHash] = useState('');
  const [torrentsLoading, setTorrentsLoading] = useState(false);
  const [torrentError, setTorrentError] = useState('');
  const [torrentRetry, setTorrentRetry] = useState(0);
  const [downloadSending, setDownloadSending] = useState(false);
  const [downloadSent, setDownloadSent] = useState('');
  const [downloadError, setDownloadError] = useState('');
  const [tvMagnet, setTvMagnet] = useState('');
  const [refresh, setRefresh] = useState(0);
  const [inbox, setInbox] = useState([]);
  const [removingReceipt, setRemovingReceipt] = useState('');
  const [inboxMessage, setInboxMessage] = useState('');
  const [inboxError, setInboxError] = useState('');
  const sendId = useRef('');
  const searchRef = useRef();
  const catalogPages = useRef({ key: '', pages: new Map() });
  const connected = Boolean(code && computer);

  useEffect(() => {
    if (!connected) { setSelected(null); setView('discover'); }
  }, [connected]);

  async function api(path, options = {}, pairingCode = code) {
    const response = await fetch(`/api${path}`, { ...options, headers: { 'Content-Type': 'application/json', 'X-Pairing-Code': pairingCode, ...options.headers } });
    if (response.status === 401 && pairingCode === currentCode.current && !options.signal?.aborted) {
      currentCode.current = '';
      sessionStorage.removeItem('couch-code');
      setCode(''); setComputer(''); setReconnecting(false); setPairOpen(true);
    }
    const data = await response.json();
    if (!response.ok) {
      throw new Error(data.error || 'Something went wrong. Please try again.');
    }
    return data;
  }
  useEffect(() => {
    if (!code) return;
    let active = true;
    const controller = new AbortController();
    async function checkConnection() {
      try {
        const data = await api('/status', { signal: AbortSignal.any([controller.signal, AbortSignal.timeout(5000)]) });
        if (active && currentCode.current === code) { setReconnecting(false); setComputer(data.name); setCanManageFolders(data.canManageFolders === true); setEngineReady(data.torrentEngineReady === true); setEngineError(data.torrentEngineError || 'Downloads are unavailable. Restart Couch Cue on your computer and try again.'); }
      } catch { if (active && currentCode.current === code) setReconnecting(true); }
    }
    checkConnection();
    const timer = setInterval(checkConnection, 10000);
    return () => { active = false; controller.abort(); clearInterval(timer); };
  }, [code, refresh]);

  useEffect(() => {
    if (!code || !computer || ['torrents', 'options'].includes(view)) return;
    const controller = new AbortController();
    setLoading(true); setError(''); setMore(false); setPageComplete(false);
    const catalogKey = JSON.stringify([code, view, searchQuery, kind, sort]);
    if (catalogPages.current.key !== catalogKey || (page === 1 && catalogPages.current.page > 1)) {
      catalogPages.current = { key: catalogKey, pages: new Map() };
      setItems([]); setWarnings([]);
    }
    catalogPages.current.page = page;
    const url = view === 'inbox' ? '/inbox' : `/search?${new URLSearchParams({ q: searchQuery, kind, sort, page })}`;
    api(url, { signal: controller.signal }).then(data => {
      if (controller.signal.aborted) return;
      if (view === 'inbox') setInbox(data.items);
      else {
        const pages = catalogPages.current.pages;
        // Keep the healthy provider's titles when retrying an incomplete page.
        const previousPage = pages.get(page);
        const retained = previousPage?.complete === false ? previousPage.items : [];
        pages.set(page, { complete: data.pageComplete !== false, items: [...new Map([...retained, ...data.items].map(item => [keyOf(item), item])).values()] });
        const accumulated = [...new Map([...pages.entries()].sort(([a], [b]) => a - b).flatMap(([, result]) => result.items).map(item => [keyOf(item), item])).values()];
        if (sort === 'rating' || sort === 'newest') {
          const field = sort === 'rating' ? 'rating' : 'year';
          accumulated.sort((a, b) => (Number(b[field]) || 0) - (Number(a[field]) || 0));
        }
        setItems(accumulated);
        setMore(Boolean(data.hasMore)); setPageComplete(data.pageComplete !== false); setWarnings(data.warnings || []);
      }
    }).catch(err => { if (!controller.signal.aborted && err.name !== 'AbortError') setError(err.message); }).finally(() => { if (!controller.signal.aborted) setLoading(false); });
    return () => controller.abort();
  }, [code, computer, view, searchQuery, kind, sort, page, refresh]);

  useEffect(() => {
    if (selected?.kind !== 'tv') return;
    const controller = new AbortController();
    setSeasonsLoading(true); setSeasonError('');
    api(`/seasons?showId=${encodeURIComponent(selected.id)}`, { signal: controller.signal }).then(data => {
      setSeasons(data.items);
    }).catch(err => { if (err.name !== 'AbortError') setSeasonError(err.message); }).finally(() => {
      if (!controller.signal.aborted) setSeasonsLoading(false);
    });
    return () => controller.abort();
  }, [selected?.id, selected?.kind, code, seasonRetry]);

  async function pair(e) {
    e.preventDefault(); e.currentTarget.elements.namedItem('pair-code')?.blur(); setPairError(''); setPairing(true);
    try {
      const value = codeInput.trim();
      const data = await api('/status', {}, value);
      setCanManageFolders(data.canManageFolders === true); setEngineReady(data.torrentEngineReady === true); setEngineError(data.torrentEngineError || 'Downloads are unavailable. Restart Couch Cue on your computer and try again.');
      currentCode.current = value;
      sessionStorage.setItem('couch-code', value); setCode(value); setComputer(data.name); setReconnecting(false); setPairOpen(false); setCodeInput('');
    } catch (err) { setPairError(err.message); }
    finally { setPairing(false); }
  }
  useEffect(() => {
    if (selected?.kind !== 'movie') return;
    const controller = new AbortController();
    setTorrentsLoading(true); setTorrentError(''); setTorrents([]); setTorrentHash('');
    async function load() {
      const data = await api(`/torrents?${new URLSearchParams({ movieId: selected.id })}`, { signal: controller.signal });
      if (controller.signal.aborted) return;
      setTorrents(data.items); setTorrentHash(data.items[0]?.hash || '');
    }
    load().catch(err => { if (err.name !== 'AbortError') setTorrentError(err.message); }).finally(() => {
      if (!controller.signal.aborted) setTorrentsLoading(false);
    });
    return () => controller.abort();
  }, [selected?.id, selected?.kind, code, torrentRetry]);

  async function startDownload() {
    setDownloadSending(true); setDownloadError('');
    try {
      const result = await api('/downloads', { method: 'POST', body: JSON.stringify({ kind: selected.kind, id: selected.id, ...(selected.kind === 'movie' ? { hash: torrentHash } : { magnetUri: tvMagnet.trim(), ...(seasonId ? { seasonId } : {}) }) }) });
      setDownloadSent(result.duplicate ? 'Already in downloads.' : 'Added to downloads.');
    } catch (err) { setDownloadError(err.message); }
    finally { setDownloadSending(false); }
  }
  function openItem(item) { setSelected(item); setTorrents([]); setTorrentHash(''); setTorrentError(''); setTorrentsLoading(item.kind === 'movie'); setDownloadSent(''); setDownloadError(''); setTvMagnet(''); setSeasons([]); setSeasonId(item.season?.id || ''); setSeasonError(''); setSeasonsLoading(item.kind === 'tv'); setSent(false); setSendError(''); setSendWarning(item.handlerWarning || ''); sendId.current = requestId(); }

  function changeSeason(value) { setSeasonId(value); setTorrents([]); setTorrentHash(''); setTorrentsLoading(false); setTvMagnet(''); setDownloadSent(''); setDownloadError(''); setSent(false); setSendError(''); setSendWarning(''); sendId.current = requestId(); }
  async function send() {
    setSending(true); setSendError('');
    try {
      const result = await api('/selections', { method: 'POST', body: JSON.stringify({ kind: selected.kind, id: selected.id, requestId: sendId.current, ...(selected.kind === 'tv' && seasonId ? { seasonId } : {}) }) });
      setSent(true); setRefresh(r => r + 1); setSendWarning(result.handlerWarning || '');
    } catch (err) { setSendError(err.message); }
    finally { setSending(false); }
  }
  async function removeSaved(item) {
    setRemovingReceipt(item.receiptId); setInboxMessage(''); setInboxError('');
    try {
      const result = await api('/inbox/remove', { method: 'POST', body: JSON.stringify({ receiptId: item.receiptId }) });
      if (result.stale) {
        setInboxMessage('This entry was saved again on another device. The list has been refreshed; review it before removing.');
        setRefresh(r => r + 1);
        return;
      }
      setInbox(entries => entries.filter(entry => entry.receiptId !== item.receiptId));
      setInboxMessage(`${item.title}${item.season ? ` — ${seasonLabel(item.season)}` : ''} removed from saved list.`);
      setRefresh(r => r + 1);
    } catch (err) { setInboxError(err.message); }
    finally { setRemovingReceipt(''); }
  }
  function changeView(value) { if (!connected) return; setView(value); setPage(1); setError(''); }
  const list = view === 'inbox' ? inbox : items;

  return <>
    <header className="header"><a href={connected ? "/" : undefined} className="brand" aria-label="Couch Cue home"><img className="brand-icon" src="/couch-cue.svg" width="37" height="37" alt=""/>Couch<span className="brand-light">Cue</span><span className="brand-dot">®</span></a><nav aria-label="Main navigation"><button disabled={!connected} className={view === 'discover' ? 'nav-active' : ''} onClick={() => changeView('discover')}>Discover</button><button disabled={!connected} className={view === 'inbox' ? 'nav-active' : ''} onClick={() => changeView('inbox')}><Icon name="inbox" size={17}/>Inbox</button><button disabled={!connected} className={view === 'torrents' ? 'nav-active' : ''} onClick={() => changeView('torrents')}><Icon name="download" size={17}/>Downloads</button><button disabled={!connected} className={view === 'options' ? 'nav-active' : ''} onClick={() => changeView('options')}>Settings</button></nav><button className={`connection ${computer && !reconnecting ? 'connected' : ''}`} onClick={() => { setPairError(''); setPairOpen(true); }}><span className="status-dot"/><span>{reconnecting ? 'Reconnecting…' : computer ? 'Computer connected' : 'Connect computer'}</span><Icon name="computer" size={17}/></button></header>
    <main>
      {reconnecting && !selected && <div className="notice" role="status">Reconnecting… Your place is saved. Retrying automatically.</div>}
      {!connected ? <div className="empty connect-empty"><span className="empty-icon"><Icon name="computer" size={32}/></span><h3>Meet your movie-night remote.</h3><p>Connect your computer to explore the catalog and send your picks.</p><button className="primary" onClick={() => { setPairError(''); setPairOpen(true); }}>Connect your computer <Icon name="arrow" size={18}/></button></div> : view === 'options' ? <OptionsPage api={api} canManageFolders={canManageFolders}/> : view === 'torrents' ? <DownloadsPage api={api} canManageFolders={canManageFolders} code={code} configured={engineReady} engineError={engineError}/> : <>
      {view === 'discover' ? <>
        <form className="search" onSubmit={e => { e.preventDefault(); setSearchQuery(query.trim()); setPage(1); setRefresh(r => r + 1); }}><Icon name="search" size={23}/><input ref={searchRef} value={query} onChange={e => setQuery(e.target.value)} placeholder="Search movies and TV shows…" aria-label="Search movies and TV shows" maxLength={200}/>{query && <button type="button" className="icon-button" aria-label="Clear search" onClick={() => { setQuery(''); setSearchQuery(''); setPage(1); }}><Icon name="close" size={17}/></button>}<button className="search-submit" aria-label="Search">Search<Icon name="arrow" size={18}/></button></form>
        <div className="catalog-toolbar"><div className="tabs" role="group" aria-label="Catalog type">{[['all','Everything'],['movie','Movies'],['tv','TV shows']].map(([value,label]) => <button key={value} aria-pressed={kind === value} className={kind === value ? 'active' : ''} onClick={() => { setKind(value); setPage(1); }}>{label}</button>)}</div><label className="sort"><span>Sort by</span><select aria-label="Sort results" aria-describedby={sort !== 'popular' && kind !== 'movie' ? 'catalog-sort-scope' : undefined} value={sort} onChange={e => { setSort(e.target.value); setPage(1); }}><option value="popular">Catalog order</option><option value="rating">{kind === 'movie' ? 'Top rated' : 'Rating (loaded)'}</option><option value="newest">{kind === 'movie' ? 'Newest release' : 'Year (loaded)'}</option></select></label></div>
        <div className="section-heading"><h2>{searchQuery ? `Results for “${searchQuery}”` : 'Make a night of it'}<span>{searchQuery ? 'FIND YOUR MATCH' : 'PICK SOMETHING GOOD'}</span></h2><span className="catalog-note">Movies & series, all in one place.</span></div>
        {sort !== 'popular' && kind !== 'movie' && <p id="catalog-sort-scope" className="catalog-sort-note" style={{ fontSize: 12, lineHeight: 1.6, margin: '-8px 0 22px' }}>TV titles are sorted within the results loaded so far. Load more to compare more titles.</p>}
      </> : <section className="inbox-intro"><div className="section-heading"><h1>Inbox: your saved list</h1><button className="text-button" disabled={loading || Boolean(removingReceipt)} onClick={() => setRefresh(r => r + 1)}>Refresh inbox <Icon name="arrow" size={16}/></button></div><p>Save titles and seasons here for later. Saving does not start a download.</p><p>Showing the newest 50 unique saved titles and seasons. Remove an entry to clear it from this list; downloads and files are kept.</p><p role="status">{loading ? 'Loading saved list…' : `${inbox.length} of up to 50 entries shown.`} {inboxMessage}</p>{inboxError && <p className="error-text" role="alert">{inboxError}</p>}</section>}
      <>
        {warnings.length > 0 && <div className="notice" role="status">{warnings.join(' ')} {view === 'discover' && !pageComplete && 'Retry this page to load the missing titles before exploring more.'} <button disabled={loading} onClick={() => setRefresh(r => r + 1)}>Retry</button></div>}
        {error && <div className="notice error" role="alert">{error} <button onClick={() => setRefresh(r => r + 1)}>Try again</button></div>}
        <div className="grid" aria-busy={loading}>{list.map((item, index) => <div className="card-container" key={item.receiptId || keyOf(item)}><button className="card" onClick={() => openItem(item)} style={{ '--i': Math.min(index, 10) }}><div className="poster"><Poster item={item}/><span className="type-pill">{item.kind === 'tv' ? 'SERIES' : 'FILM'}</span>{item.rating > 0 && <span className="rating"><span>★</span> {Number(item.rating).toFixed(1)}</span>}<span className="poster-action">{view === 'inbox' ? 'View selection' : 'Take a closer look'}<Icon name="arrow" size={17}/></span></div><div className="card-meta"><h3>{item.title}</h3><p>{item.year || 'Year unknown'}<span>·</span>{item.genres?.[0] || (item.kind === 'tv' ? 'TV series' : 'Movie')}</p>{item.season && <small className="inbox-season">{seasonLabel(item.season)}</small>}{view === 'inbox' && <><small>Saved {new Date(item.receivedAt).toLocaleString()}</small>{item.handlerWarning && <small className="error-text handler-warning">{item.handlerWarning}</small>}</>}</div></button>{view === 'inbox' && <button className="text-button inbox-remove" disabled={Boolean(removingReceipt) || !item.receiptId} aria-label={`Remove ${item.title}${item.season ? ` — ${seasonLabel(item.season)}` : ''} from saved list`} onClick={() => removeSaved(item)}>{removingReceipt === item.receiptId ? 'Removing…' : 'Remove from saved list'}</button>}</div>)}{loading && page === 1 && Array.from({length: 6}, (_, i) => <div className="skeleton" key={`sk-${i}`}><div/><span/><span/></div>)}</div>
        {!loading && !error && list.length === 0 && <div className="empty"><Icon name={view === 'inbox' ? 'inbox' : 'search'} size={32}/><h3>{view === 'inbox' ? 'Your next movie night starts here.' : 'No titles found.'}</h3><p>{view === 'inbox' ? 'Choose a title in Discover and save it to your inbox. Saving does not start a download.' : 'Try another title or switch between movies and TV shows.'}</p></div>}
        {view === 'discover' && more && !error && <div className="load-more"><button className="secondary" disabled={loading || !pageComplete} onClick={() => { if (!loading && pageComplete) setPage(p => p + 1); }}>{loading ? 'Finding more…' : 'Explore more'}<Icon name="arrow" size={18}/></button></div>}
      </>
      </>}
      <section className="how-it-works"><div className="how-title"><Icon name="computer" size={25}/><h3>Small screen.<br/>Big plans.</h3></div><p><b>01</b> Find your next watch.</p><p><b>02</b> Send it to your computer.</p><p><b>03</b> Settle into the couch.</p></section>
    </main>
    <footer><span className="footer-brand">CouchCue<span> — A little less browsing. A little more watching.</span></span><span>Movie data: <a href="https://yts.gg/api" target="_blank" rel="noreferrer">YTS</a> · TV data: <a href="https://www.tvmaze.com" target="_blank" rel="noreferrer">TVmaze</a> (<a href="https://creativecommons.org/licenses/by-sa/4.0/" target="_blank" rel="noreferrer">CC BY-SA</a>)</span></footer>
    <div className="mobile-nav"><button disabled={!connected} className={view === 'discover' ? 'active' : ''} onClick={() => { changeView('discover'); window.scrollTo({top: 0, behavior: 'smooth'}); }}><Icon name="search"/>Discover</button><button disabled={!connected} className={view === 'inbox' ? 'active' : ''} onClick={() => changeView('inbox')}><Icon name="inbox"/>Inbox</button><button disabled={!connected} className={view === 'torrents' ? 'active' : ''} onClick={() => changeView('torrents')}><Icon name="download"/>Downloads</button><button disabled={!connected} className={view === 'options' ? 'active' : ''} onClick={() => changeView('options')}><Icon name="computer"/>Settings</button></div>

    {pairOpen && <Dialog onClose={() => setPairOpen(false)} label="Connect your computer"><span className="dialog-symbol"><Icon name="computer" size={32}/></span><div className="eyebrow">PHONE, MEET COMPUTER</div><h2>{computer ? 'You’re connected.' : 'A perfect pairing.'}</h2><p>Open this app on your phone using the Wi-Fi address printed by <code>npm start</code>. Keep both devices on the same network.</p>{computer && <div className="paired-note"><span className="status-dot"/> Connected to <b>{computer}</b></div>}<form onSubmit={pair}><label htmlFor="pair-code">Connect to PC</label><input id="pair-code" autoComplete="off" autoCapitalize="none" spellCheck="false" value={codeInput} onChange={e => setCodeInput(e.target.value)} placeholder="Code shown in your computer’s terminal" required/><small>The code is saved for this browser session.</small>{pairError && <p className="error-text" role="alert">{pairError}</p>}<button className="primary full" disabled={pairing}>{pairing ? 'Connecting…' : 'Connect'}<Icon name="arrow" size={18}/></button></form>{computer && <button className="disconnect" onClick={() => { currentCode.current = ''; sessionStorage.removeItem('couch-code'); setCode(''); setComputer(''); setReconnecting(false); setItems([]); setInbox([]); setPairOpen(false); }}>Disconnect this browser</button>}</Dialog>}
    {connected && selected && <Dialog wide label={selected.title} onClose={() => { if (!sending && !downloadSending) setSelected(null); }}><div className="detail-poster"><Poster item={selected}/></div><div className="detail-content">{reconnecting && <div className="notice" role="status">Reconnecting… Your place is saved. Retrying automatically.</div>}<div className="eyebrow">{selected.kind === 'tv' ? 'TELEVISION SERIES' : 'FEATURE FILM'}</div><h2>{selected.title}</h2><div className="detail-meta">{selected.year || 'Year unknown'}{selected.runtime > 0 && <> · {selected.runtime} min{selected.kind === 'tv' ? ' / episode' : ''}</>}{selected.rating > 0 && <span className="detail-rating">★ {Number(selected.rating).toFixed(1)}</span>}</div><div className="genre-list">{selected.genres?.map(g => <span key={g}>{g}</span>)}</div><p className="synopsis">{selected.summary || 'The catalog hasn’t added a synopsis for this title yet.'}</p>{selected.imdbId && <a className="imdb-link" href={`https://www.imdb.com/title/${selected.imdbId}/`} target="_blank" rel="noreferrer">View on IMDb ↗</a>}{selected.kind === 'tv' && <div className="season-picker">
  <label htmlFor="season-select">Choose a season</label>
  <select id="season-select" value={seasonId} disabled={seasonsLoading || sending || downloadSending} onChange={e => changeSeason(e.target.value)}>
    <option value="">All seasons</option>
    {seasonId && !seasons.some(s => s.id === seasonId) && <option value={seasonId}>{selected.season ? seasonLabel(selected.season) : 'Selected season'}</option>}
    {seasons.map(season => <option key={season.id} value={season.id}>{seasonLabel(season)}{season.episodeCount != null ? ` · ${season.episodeCount} episodes` : ''}</option>)}
  </select>
  {seasonsLoading && <small role="status">Loading seasons…</small>}
  {seasonError && <div className="error-text" role="alert">Could not load seasons. <button className="season-retry" onClick={() => setSeasonRetry(r => r + 1)}>Try again</button></div>}
  {!seasonsLoading && !seasonError && seasons.length === 0 && <small>No individual seasons are listed for this show yet.</small>}
</div>}<section className="download-box" aria-label="Download">
  <h3>Download</h3>
  {selected.kind === 'movie' && <div className="season-picker">
    <label htmlFor="torrent-select">Choose a version</label>
    <select id="torrent-select" value={torrentHash} disabled={torrentsLoading || downloadSending || !torrents.length} onChange={e => { setTorrentHash(e.target.value); setTvMagnet(''); setDownloadSent(''); setDownloadError(''); }}>
      {!torrents.length && <option value="">{torrentsLoading ? 'Loading versions…' : 'No versions available'}</option>}
      {torrents.map(t => <option key={t.hash} value={t.hash}>{selected.kind === 'tv' ? `${t.title} · ${bytes(t.sizeBytes)}` : [t.quality, t.type, t.size].filter(Boolean).join(' · ') || t.hash.slice(0, 8)}{t.seeds != null ? ' · ' + t.seeds + ' seeds' : ''}</option>)}
    </select>
    {torrentsLoading && <small role="status">Loading available versions…</small>}
    {torrentError && <p className="error-text" role="alert">{torrentError} <button className="season-retry" onClick={() => setTorrentRetry(r => r + 1)}>Try again</button></p>}
    {!torrentsLoading && !torrentError && !torrents.length && <small>No magnet links are available for this movie.</small>}
  </div>}
  {selected.kind === 'tv' && <div className="season-picker">
    <label htmlFor="tv-magnet">TV magnet link</label>
    <input id="tv-magnet" type="text" value={tvMagnet} maxLength={3500} placeholder="magnet:?xt=urn:btih:…" autoComplete="off" spellCheck="false" disabled={downloadSending} onChange={e => { setTvMagnet(e.target.value); setDownloadSent(''); setDownloadError(''); }}/>
    <small>Downloads all files included in this link.</small>
  </div>}
  <button className="primary full" disabled={!engineReady || downloadSending || Boolean(downloadSent) || (selected.kind === 'movie' ? !torrentHash || torrentsLoading : !tvMagnet.trim() || seasonsLoading || Boolean(seasonId && !seasons.some(s => s.id === seasonId)))} onClick={startDownload}><Icon name={downloadSent ? 'check' : 'arrow'} size={18}/>{downloadSending ? 'Starting download…' : downloadSent || 'Download'}</button>
  <small>{engineReady ? 'Uses your download and seeding preferences in Settings.' : engineError}</small>
  {downloadSent && <p className="download-status" role="status">{downloadSent}</p>}
  {downloadError && <p className="error-text" role="alert">{downloadError}</p>}
</section><div className="send-box"><button className="secondary full" disabled={sending || sent || downloadSending || (selected.kind === 'tv' && (seasonsLoading || (seasonId && !seasons.some(s => s.id === seasonId))))} onClick={send}><Icon name={sent ? 'check' : 'inbox'} size={19}/>{sent ? 'Saved to inbox.' : sending ? 'Saving…' : 'Save to inbox'}</button><small>Saves this selection in your inbox for later. Saving does not start a download. The inbox shows the newest 50 unique titles and seasons.</small>{sendError && <p className="error-text" role="alert">{sendError}</p>}{sendWarning && <p className="error-text" role="status">{sendWarning}</p>}</div></div></Dialog>}
  </>;
}
createRoot(document.getElementById('root')).render(<App/>);
