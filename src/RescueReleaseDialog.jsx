import React, { useEffect, useRef, useState } from 'react';
import { formatSize, qualityBucket, QUALITY_ORDER } from './ReleasePicker';

export default function RescueReleaseDialog({ Dialog, torrent, api, showAdvanced, onClose, onReplaced }) {
  const torrentId = torrent.torrent_id;
  const [result, setResult] = useState(null);
  const [refresh, setRefresh] = useState(0);
  const [filter, setFilter] = useState('all');
  const [choice, setChoice] = useState('');
  const [error, setError] = useState('');
  const [sending, setSending] = useState(false);
  const generation = useRef(0);

  useEffect(() => {
    const controller = new AbortController();
    const current = ++generation.current;
    const params = new URLSearchParams({ torrentId });
    if (refresh) params.set('refresh', '1');
    setResult(null);
    setError('');
    setFilter('all');
    setChoice('');
    api(`/downloads/rescue-releases?${params}`, { signal: controller.signal }).then(data => {
      if (current === generation.current) setResult(data);
    }).catch(err => {
      if (current === generation.current) setError(err.message);
    });
    return () => {
      generation.current++;
      controller.abort();
    };
  }, [api, torrentId, refresh]);

  async function replace(deleteFiles) {
    setSending(true);
    setError('');
    try {
      const data = await api('/downloads/rescue', {
        method: 'POST', body: JSON.stringify({ torrentId, releaseId: choice, deleteFiles }),
      });
      onReplaced(data.message);
    } catch (err) {
      setError(err.message);
      setSending(false);
    }
  }

  const items = result?.items || [];
  const buckets = new Set(items.map(qualityBucket));
  const visible = items.filter(r => filter === 'all' || qualityBucket(r) === filter)
    .sort((a, b) => (b.seeds ?? -1) - (a.seeds ?? -1));
  return <Dialog label="Try another release" onClose={() => { if (!sending) onClose(); }}>
    <div className="rescue-picker">
      <h2>Try another release</h2>
      <strong>{result?.title || torrent.name}{result?.seasonNumber != null && ` - Season ${result.seasonNumber}`}</strong>
      <button className="secondary" disabled={sending} onClick={() => setRefresh(n => n + 1)}>Refresh releases</button>
      {!result && !error && <p role="status">Searching releases...</p>}
      {result?.warnings?.length > 0 && <p role="status">{result.warnings.join(' ')}</p>}
      {buckets.size > 1 && <div className="release-filters" role="group" aria-label="Filter by resolution">
        {['all', ...QUALITY_ORDER, 'other'].filter(q => q === 'all' || buckets.has(q)).map(q =>
          <button key={q} className={`release-pill${filter === q ? ' active' : ''}`} aria-pressed={filter === q}
            disabled={sending} onClick={() => { setFilter(q); setChoice(''); }}>
            {q === 'all' ? 'All' : q === 'other' ? 'Other' : q}
          </button>)}
      </div>}
      {visible.length > 0 && <div className="release-list">
        {visible.map(r => <button key={r.releaseId} className={`release-row${choice === r.releaseId ? ' is-selected' : ''}`}
          aria-pressed={choice === r.releaseId} disabled={sending || r.alreadyTried}
          onClick={() => { setChoice(r.releaseId); setError(''); }}>
          <strong>{r.alreadyTried && 'Already tried - '}{r.title}</strong>
          <span>{[r.quality, formatSize(r.sizeBytes), r.seeds == null ? 'Seeds unknown' : `${r.seeds} seeds`].filter(Boolean).join(' / ')}</span>
          {showAdvanced && <small>{[r.indexer, r.source, r.codec, r.language].filter(Boolean).join(' / ')}</small>}
        </button>)}
      </div>}
      {result && !visible.some(r => !r.alreadyTried) && <p>No alternative releases available. {filter === 'all' ? 'Refresh later to try again.' : 'Choose All to see other resolutions.'}</p>}
      {choice && <>
        <p>Replacing removes the stalled download from Downloads. Keep its incomplete files on disk or permanently delete them.</p>
        <button className="primary" disabled={sending} onClick={() => replace(false)}>Replace &amp; keep incomplete files</button>
        <button className="secondary delete-incomplete" disabled={sending} onClick={() => replace(true)}>Replace &amp; delete incomplete files</button>
      </>}
      {sending && <p role="status">Replacing download...</p>}
      {error && <div className="notice error" role="alert">{error}</div>}
    </div>
  </Dialog>;
}
