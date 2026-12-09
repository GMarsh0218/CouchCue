import React, { useEffect, useRef, useState } from 'react';

const size = n => n == null ? 'Size unknown' : `${(Number(n) / 1024 ** 3).toFixed(2)} GB`;
const RELEASE_CACHE_TTL_MS = 60000;
const RELEASE_CACHE_MAX = 32;

export default function ReleasePicker({ api, code = '', releasesCache, item, seasonId, seasons, seasonsLoading, engineReady, engineError, downloadSending, setDownloadSending, openSettings }) {
  const [mode, setMode] = useState('releases');
  const [releases, setReleases] = useState([]);
  const [choice, setChoice] = useState('');
  const [loading, setLoading] = useState(false);
  const [searched, setSearched] = useState(false);
  const [error, setError] = useState('');
  const [errorCode, setErrorCode] = useState('');
  const [warnings, setWarnings] = useState([]);
  const [magnet, setMagnet] = useState('');
  const [sent, setSent] = useState('');
  const controller = useRef(null);
  const generation = useRef(0);
  const mounted = useRef(true);
  const legacy = item.kind === 'movie' && Boolean(item.receiptId) && (item.source === 'yts' || !item.source);
  const season = seasons.find(s => String(s.id) === seasonId);
  const numberedSeason = season && Number.isInteger(season.number) && season.number >= 0;
  const canSearch = item.kind !== 'tv' || (!seasonsLoading && Boolean(numberedSeason));

  const baseParams = () => legacy
    ? { receiptId: item.receiptId }
    : { source: item.source, kind: item.kind, id: item.id, ...(item.kind === 'tv' ? { seasonId } : {}) };
  const cacheKeyOf = params => `${code}|${new URLSearchParams(params).toString()}`;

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
    setMode(value); setLoading(false); setReleases([]); setChoice(''); setSearched(false); setWarnings([]); setError(''); setErrorCode(''); setSent('');
  }
  async function search(refresh = false) {
    if (!canSearch || loading || downloadSending) return;
    controller.current?.abort();
    const params = baseParams();
    const cacheKey = cacheKeyOf(params);
    const cache = releasesCache?.current;
    if (!refresh && cache) {
      const cached = cache.get(cacheKey);
      if (cached && cached.expires > Date.now()) {
        cache.delete(cacheKey);
        cache.set(cacheKey, cached);
        setChoice(''); setReleases(cached.items); setWarnings(cached.warnings); setError(''); setErrorCode(''); setSent(''); setSearched(true); setLoading(false);
        return;
      }
    }
    if (refresh && cache) cache.delete(cacheKey);
    const next = new AbortController(); controller.current = next;
    const current = ++generation.current;
    setLoading(true); setChoice(''); setReleases([]); setWarnings([]); setError(''); setErrorCode(''); setSent(''); setSearched(true);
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
    if (downloadSending || !engineReady || sent) return;
    if (mode === 'releases' && (!choice || loading || !releases.some(r => r.releaseId === choice))) return;
    if (mode === 'manual' && (!magnet.trim() || seasonsLoading || (seasonId && !season))) return;
    const payload = mode === 'manual' ? { source: 'tvmaze', kind: 'tv', id: item.id, magnetUri: magnet.trim(), ...(seasonId ? { seasonId } : {}) }
      : legacy ? { receiptId: item.receiptId, releaseId: choice }
      : { source: item.source, kind: item.kind, id: item.id, ...(item.kind === 'tv' ? { seasonId } : {}), releaseId: choice };
    setDownloadSending(true); setError(''); setErrorCode('');
    try {
      const result = await api('/downloads', { method: 'POST', body: JSON.stringify(payload) });
      if (mounted.current) setSent(result.duplicate ? 'Already in downloads.' : 'Added to downloads.');
    } catch (err) {
      if (err.code === 'expired_release' || err.status === 409) {
        releasesCache?.current?.delete(cacheKeyOf(baseParams()));
      }
      if (mounted.current) { setError(err.message); setErrorCode(err.code || ''); if (mode === 'releases') setChoice(''); }
    } finally { setDownloadSending(false); }
  }
  return <section className="download-box" aria-label="Download">
    <h3>Download</h3>
    {item.kind === 'tv' && <div className="season-picker"><label htmlFor="download-mode">Download method</label><select id="download-mode" value={mode} disabled={downloadSending} onChange={e => resetMode(e.target.value)}><option value="releases">Find releases</option><option value="manual">Manual magnet link</option></select></div>}
    {mode === 'releases' ? <div className="season-picker">
      {item.kind === 'tv' && !canSearch && <small>Choose a numbered season to find releases. You can still save all seasons or use a manual magnet.</small>}
      {searched && <div className="release-controls">
        <button type="button" className="secondary release-refresh" aria-label="Refresh releases" title="Refresh releases" disabled={!canSearch || loading || downloadSending} onClick={() => search(true)}><svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M20 7v5h-5M4 17v-5h5M6.1 6.1a8 8 0 0 1 13.2 3M4.7 14.9a8 8 0 0 0 13.2 3"/></svg></button>
        <select id="release-select" aria-label="Release" value={choice} disabled={loading || downloadSending || !releases.length} onChange={e => { setChoice(e.target.value); setError(''); setSent(''); }}><option value="">{loading ? 'Searching…' : releases.length ? 'Select a release…' : 'No releases available'}</option>{releases.map(r => <option key={r.releaseId} value={r.releaseId}>{[r.title, r.indexer, r.quality, r.codec, r.language, size(r.sizeBytes), r.seeds == null ? 'Seeds unknown' : `${r.seeds} seeds`, r.peers == null ? 'Peers unknown' : `${r.peers} peers`, r.publishedAt || ''].filter(Boolean).join(' · ')}</option>)}</select>
      </div>}
      {loading && <small role="status">Searching releases…</small>}
      {warnings.length > 0 && <p role="status">{warnings.join(' ')}</p>}
      {searched && !loading && !error && !releases.length && <small>No releases found. Try refreshing or check your indexers.</small>}
    </div> : <div className="season-picker"><label htmlFor="tv-magnet">TV magnet link</label><input id="tv-magnet" type="text" value={magnet} maxLength={3500} placeholder="magnet:?xt=urn:btih:…" autoComplete="off" spellCheck="false" disabled={downloadSending} onChange={e => { setMagnet(e.target.value); setSent(''); setError(''); }}/><small>Downloads all files included in this link.</small></div>}
    <button className="primary full" disabled={!engineReady || downloadSending || Boolean(sent) || (mode === 'releases' ? !choice || loading || !canSearch : !magnet.trim() || seasonsLoading || Boolean(seasonId && !season))} onClick={download}>{downloadSending ? 'Starting download…' : sent || 'Download'}</button>
    {!engineReady && <small>{engineError}</small>}
    {sent && <p className="download-status" role="status">{sent}</p>}{error && <p className="error-text" role="alert">{error} {['setup_required', 'invalid_credentials'].includes(errorCode) && <button type="button" className="text-button" onClick={openSettings}>Open settings</button>}</p>}
  </section>;
}
