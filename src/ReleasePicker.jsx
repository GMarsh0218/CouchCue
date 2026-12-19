import React, { useEffect, useMemo, useRef, useState } from 'react';

export const QUALITY_ORDER = ['2160p', '1080p', '720p', '480p'];
const RELEASE_CACHE_TTL_MS = 60000;
const RELEASE_CACHE_MAX = 32;

export function formatSize(n) {
  if (n == null) return 'Size unknown';
  const bytes = Number(n);
  if (!Number.isFinite(bytes) || bytes <= 0) return 'Size unknown';
  if (bytes >= 1024 ** 3) return `${(bytes / 1024 ** 3).toFixed(2)} GB`;
  if (bytes >= 1024 ** 2) return `${Math.round(bytes / 1024 ** 2)} MB`;
  return `${Math.max(1, Math.round(bytes / 1024))} KB`;
}

function formatAge(value) {
  if (!value) return '';
  const ts = Date.parse(value);
  if (Number.isNaN(ts)) return value;
  const mins = Math.max(0, Math.floor((Date.now() - ts) / 60000));
  if (mins < 60) return 'Just now';
  const hours = Math.floor(mins / 60);
  if (hours < 24) return `${hours}h ago`;
  const days = Math.floor(hours / 24);
  if (days < 30) return `${days}d ago`;
  const months = Math.floor(days / 30);
  if (months < 12) return `${months}mo ago`;
  return `${Math.floor(months / 12)}y ago`;
}

export function qualityBucket(release) {
  const q = (release.quality || '').toLowerCase();
  return QUALITY_ORDER.includes(q) ? q : 'other';
}

export default function ReleasePicker({ api, code = '', releasesCache, item, seasonId, seasons, seasonsLoading, engineReady, engineError, downloadSending, setDownloadSending, openSettings, onDownloaded, onSuggestionConflict, suggestionId = '', disabled = false, showAdvanced = false }) {
  const [mode, setMode] = useState('releases');
  const [releases, setReleases] = useState([]);
  const [qualityFilter, setQualityFilter] = useState('all');
  const [choice, setChoice] = useState('');
  const [loading, setLoading] = useState(false);
  const [searched, setSearched] = useState(false);
  const [error, setError] = useState('');
  const [errorCode, setErrorCode] = useState('');
  const [warnings, setWarnings] = useState([]);
  const [magnet, setMagnet] = useState('');
  const [manualStatus, setManualStatus] = useState('');
  const [releaseStatuses, setReleaseStatuses] = useState(() => new Map());
  const sent = mode === 'manual' ? manualStatus : releaseStatuses.get(choice);
  const controller = useRef(null);
  const generation = useRef(0);
  const mounted = useRef(true);
  const busy = disabled || downloadSending;
  const legacy = item.kind === 'movie' && Boolean(item.receiptId) && (item.source === 'yts' || !item.source);
  const season = seasons.find(s => String(s.id) === seasonId);
  const numberedSeason = season && Number.isInteger(season.number) && season.number >= 0;
  const canSearch = item.kind !== 'tv' || (!seasonsLoading && Boolean(numberedSeason));

  const baseParams = () => legacy
    ? { receiptId: item.receiptId }
    : { source: item.source, kind: item.kind, id: item.id, ...(item.kind === 'tv' ? { seasonId } : {}) };
  const cacheKeyOf = params => `${code}|${new URLSearchParams(params).toString()}`;

  const sortedReleases = useMemo(() => (
    releases.slice().sort((a, b) => {
      const sa = a.seeds == null ? -1 : Number(a.seeds);
      const sb = b.seeds == null ? -1 : Number(b.seeds);
      return sb - sa;
    })
  ), [releases]);

  const qualityOptions = useMemo(() => {
    const present = new Set(sortedReleases.map(qualityBucket));
    const known = QUALITY_ORDER.filter(q => present.has(q));
    if (known.length === 0) return [];
    if (present.has('other')) known.push('other');
    return known;
  }, [sortedReleases]);

  const filteredReleases = useMemo(() => (
    qualityFilter === 'all'
      ? sortedReleases
      : sortedReleases.filter(r => qualityBucket(r) === qualityFilter)
  ), [sortedReleases, qualityFilter]);

  const selectedRelease = useMemo(
    () => filteredReleases.find(r => r.releaseId === choice) || null,
    [filteredReleases, choice]
  );

  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; generation.current += 1; controller.current?.abort(); };
  }, []);

  useEffect(() => {
    if (mode === 'releases' && canSearch) search();
    return () => { generation.current += 1; controller.current?.abort(); };
  }, [mode, canSearch]);

  function resetMode(value) {
    generation.current += 1; controller.current?.abort();
    setMode(value); setLoading(false); setReleases([]); setQualityFilter('all'); setChoice(''); setSearched(false); setWarnings([]); setError(''); setErrorCode(''); setManualStatus('');
  }

  function changeFilter(nextFilter) {
    setQualityFilter(nextFilter);
    setError('');
    if (choice && nextFilter !== 'all') {
      const kept = sortedReleases.some(r => r.releaseId === choice && qualityBucket(r) === nextFilter);
      if (!kept) setChoice('');
    }
  }

  async function search(refresh = false) {
    if (!canSearch || loading || busy) return;
    controller.current?.abort();
    const params = baseParams();
    const cacheKey = cacheKeyOf(params);
    const cache = releasesCache?.current;
    if (!refresh && cache) {
      const cached = cache.get(cacheKey);
      if (cached && cached.expires > Date.now()) {
        cache.delete(cacheKey);
        cache.set(cacheKey, cached);
        setQualityFilter('all'); setChoice(''); setReleases(cached.items); setWarnings(cached.warnings); setError(''); setErrorCode(''); setSearched(true); setLoading(false);
        return;
      }
    }
    if (refresh && cache) cache.delete(cacheKey);
    const next = new AbortController(); controller.current = next;
    const current = ++generation.current;
    setLoading(true); setQualityFilter('all'); setChoice(''); setReleases([]); setWarnings([]); setError(''); setErrorCode(''); setReleaseStatuses(new Map()); setSearched(true);
    if (refresh) params.refresh = '1';
    try {
      const result = await api(`/releases?${new URLSearchParams(params)}`, { signal: next.signal });
      if (current !== generation.current || next.signal.aborted) return;
      const found = result.items || [];
      const foundWarnings = result.warnings || [];
      if (cache) {
        if (cache.size >= RELEASE_CACHE_MAX) cache.delete(cache.keys().next().value);
        cache.set(cacheKey, { items: found, warnings: foundWarnings, expires: Date.now() + RELEASE_CACHE_TTL_MS });
      }
      setReleases(found); setWarnings(foundWarnings);
    } catch (err) { if (current === generation.current && !next.signal.aborted) { setError(err.message); setErrorCode(err.code || ''); } }
    finally { if (current === generation.current && !next.signal.aborted) setLoading(false); }
  }

  async function download() {
    if (busy || !engineReady || sent) return;
    if (mode === 'releases' && (!selectedRelease || loading)) return;
    if (mode === 'manual' && (!magnet.trim() || seasonsLoading || (seasonId && !season))) return;
    const payload = mode === 'manual' ? { source: 'tvmaze', kind: 'tv', id: item.id, magnetUri: magnet.trim(), ...(seasonId ? { seasonId } : {}) }
      : legacy ? { receiptId: item.receiptId, releaseId: choice }
      : { source: item.source, kind: item.kind, id: item.id, ...(item.kind === 'tv' ? { seasonId } : {}), releaseId: choice };
    if (suggestionId && !legacy) payload.suggestionId = suggestionId;
    setDownloadSending(true); setError(''); setErrorCode('');
    try {
      const result = await api('/downloads', { method: 'POST', body: JSON.stringify(payload) });
      onDownloaded?.(result);
      if (mounted.current) {
        const status = result.duplicate ? 'Already in downloads.' : 'Added to downloads.';
        if (mode === 'manual') setManualStatus(status);
        else setReleaseStatuses(previous => new Map(previous).set(choice, status));
      }
    } catch (err) {
      if (err.code === 'expired_release' || err.status === 409) {
        releasesCache?.current?.delete(cacheKeyOf(baseParams()));
      }
      if (payload.suggestionId && onSuggestionConflict && (err.code === 'suggestion_already_decided' || err.status === 409)) {
        onSuggestionConflict(err.message);
        return;
      }
      if (mounted.current) { setError(err.message); setErrorCode(err.code || ''); if (mode === 'releases') setChoice(''); }
    } finally { setDownloadSending(false); }
  }

  const downloadLabel = downloadSending
    ? 'Starting download…'
    : sent
      ? sent
      : mode === 'releases' && selectedRelease
        ? `Download ${[selectedRelease.quality, selectedRelease.sizeBytes != null ? formatSize(selectedRelease.sizeBytes) : ''].filter(Boolean).join(' · ')}`.trim()
        : 'Download';

  return <section className="download-box" aria-label="Download">
    <div className="download-box-head">
      <h3>Download</h3>
      {mode === 'releases' && searched && <div className="download-box-actions">
        {!loading && releases.length > 0 && <span className="release-count">{filteredReleases.length} {filteredReleases.length === 1 ? 'release' : 'releases'}</span>}
        <button type="button" className="secondary release-refresh" aria-label="Refresh releases" title="Refresh releases" disabled={!canSearch || loading || busy} onClick={() => search(true)}>
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.75" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M20 7v5h-5M4 17v-5h5M6.1 6.1a8 8 0 0 1 13.2 3M4.7 14.9a8 8 0 0 0 13.2 3"/></svg>
        </button>
      </div>}
    </div>
    {item.kind === 'tv' && <div className="season-picker"><label htmlFor="download-mode">Download method</label><select id="download-mode" value={mode} disabled={busy} onChange={e => resetMode(e.target.value)}><option value="releases">Find releases</option><option value="manual">Manual magnet link</option></select></div>}
    {mode === 'releases' ? <div className="release-section">
      {item.kind === 'tv' && !canSearch && <small>Choose a numbered season to find releases. You can still save all seasons or use a manual magnet.</small>}
      {!loading && qualityOptions.length > 0 && <div className="release-filters" role="group" aria-label="Filter by resolution">
        <button type="button" className={`release-pill${qualityFilter === 'all' ? ' active' : ''}`} aria-pressed={qualityFilter === 'all'} disabled={busy} onClick={() => changeFilter('all')}>All</button>
        {qualityOptions.map(q => <button key={q} type="button" className={`release-pill${qualityFilter === q ? ' active' : ''}`} aria-pressed={qualityFilter === q} disabled={busy} onClick={() => changeFilter(q)}>{q === 'other' ? 'Other' : q}</button>)}
      </div>}
      {loading && <small className="release-status" role="status">Searching releases…</small>}
      {warnings.length > 0 && <p className="release-warning" role="status">{warnings.join(' ')}</p>}
      {!loading && filteredReleases.length > 0 && <div key={qualityFilter} className="release-list" role="radiogroup" aria-label="Release">
        {filteredReleases.map(r => {
          const isSelected = r.releaseId === choice;
          const specs = [r.source, r.codec, r.hdr, r.language].filter(Boolean);
          const fallbackSpec = !specs.length && !r.quality ? (r.indexer || 'Torrent') : '';
          const age = formatAge(r.publishedAt);
          const seedState = r.seeds == null ? ' is-unknown' : r.seeds < 20 ? ' is-low' : '';
          return <button
            key={r.releaseId}
            type="button"
            role="radio"
            aria-checked={isSelected}
            className={`release-row${isSelected ? ' is-selected' : ''}`}
            disabled={busy}
            onClick={() => { setChoice(r.releaseId); setError(''); }}
          >
            <span className="release-row-main">
              <span className="release-row-specs">
                {r.quality && <span className="release-quality">{r.quality}</span>}
                {(specs.length > 0 || fallbackSpec) && <span className="release-specs">{specs.length > 0 ? specs.join(' · ') : fallbackSpec}</span>}
              </span>
              <span className="release-row-right">
                <span className="release-size">{formatSize(r.sizeBytes)}</span>
                <span className={`release-seeds${seedState}`} aria-label={r.seeds == null ? 'Seeds unknown' : `${r.seeds} seeds`} title={r.seeds == null ? 'Seeds unknown' : `${r.seeds} seeds`}>
                  <span className="release-seed-dot" aria-hidden="true"/>
                  {r.seeds == null ? '—' : r.seeds}
                </span>
              </span>
            </span>
            {showAdvanced && <span className="release-advanced">
              <span className="release-raw-title">{r.title}</span>
              <span className="release-advanced-meta">
                {r.indexer && <span>{r.indexer}</span>}
                {r.leechers != null ? <span>{r.leechers} leech</span> : r.peers != null ? <span>{r.peers} peers</span> : null}
                {r.files != null && <span>{r.files} {r.files === 1 ? 'file' : 'files'}</span>}
                {age && <span>{age}</span>}
                {r.indexerFlags?.map(flag => <span key={flag} className="release-flag">{flag}</span>)}
              </span>
            </span>}
          </button>;
        })}
      </div>}
      {searched && !loading && !error && !releases.length && <small className="release-status">No releases found. Try refreshing or check your indexers.</small>}
    </div> : <div className="season-picker"><label htmlFor="tv-magnet">TV magnet link</label><input id="tv-magnet" type="text" value={magnet} maxLength={3500} placeholder="magnet:?xt=urn:btih:…" autoComplete="off" spellCheck="false" disabled={busy} onChange={e => { setMagnet(e.target.value); setManualStatus(''); setError(''); }}/><small>Downloads all files included in this link.</small></div>}
    <button className="primary full" disabled={!engineReady || busy || Boolean(sent) || (mode === 'releases' ? !selectedRelease || loading || !canSearch : !magnet.trim() || seasonsLoading || Boolean(seasonId && !season))} onClick={download}>{downloadLabel}</button>
    {!engineReady && <small>{engineError}</small>}
    {sent && <p className="download-status" role="status">{sent}</p>}{error && <p className="error-text" role="alert">{error} {['setup_required', 'invalid_credentials'].includes(errorCode) && <button type="button" className="text-button" onClick={openSettings}>Open settings</button>}</p>}
  </section>;
}
