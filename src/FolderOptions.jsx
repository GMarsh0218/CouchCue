import React, { useEffect, useRef, useState } from 'react';

export function FolderBrowser({ api, initialPath = '', onSelect, onClose }) {
  const [listing, setListing] = useState(null);
  const [path, setPath] = useState(initialPath);
  const [error, setError] = useState('');
  const [loading, setLoading] = useState(false);
  const request = useRef({ id: 0, controller: null });
  const pathInput = useRef(null);
  function invalidate() {
    request.current.controller?.abort();
    request.current.id += 1;
    setListing(null);
  }
  async function browse(value) {
    pathInput.current?.focus();
    invalidate();
    const id = request.current.id;
    const controller = new AbortController();
    request.current.controller = controller;
    setPath(value); setLoading(true); setError('');
    try {
      const data = await api(`/folders?${new URLSearchParams({ path: value })}`, { signal: controller.signal });
      if (id !== request.current.id || controller.signal.aborted) return;
      setListing(data); setPath(data.path);
    }
    catch (err) { if (id === request.current.id && !controller.signal.aborted) setError(err.message); }
    finally { if (id === request.current.id && !controller.signal.aborted) setLoading(false); }
  }
  useEffect(() => {
    const trigger = document.activeElement;
    pathInput.current?.focus();
    browse(initialPath);
    return () => {
      request.current.id += 1;
      request.current.controller?.abort();
      requestAnimationFrame(() => { if (trigger?.isConnected && !trigger.disabled) trigger.focus(); });
    };
  }, []);
  function close() {
    invalidate();
    onClose();
  }
  return <section className="folder-browser" aria-label="Browse folders on server PC">
    <h3>Choose a folder on the PC</h3>
    <form onSubmit={e => { e.preventDefault(); browse(path); }}><label htmlFor="pc-folder-path">PC folder path</label><div className="folder-path"><input ref={pathInput} id="pc-folder-path" value={path} onChange={e => { invalidate(); setPath(e.target.value); setLoading(false); setError(''); }} placeholder="Enter an absolute PC path"/><button className="secondary" disabled={loading}>Open</button></div></form>
    {loading && <p role="status">Loading folders…</p>}
    {error && <p className="error-text" role="alert">{error}</p>}
    {listing && <><p className="folder-current">{listing.path || 'PC drives'}</p><div className="folder-list" aria-busy={loading}><button disabled={loading} onClick={() => browse('')}>PC drives</button>{listing.parent !== null && <button disabled={loading} onClick={() => browse(listing.parent)}>Parent folder</button>}{listing.items.map(item => <button key={item.path} disabled={loading} onClick={() => browse(item.path)}>{item.name} →</button>)}{!listing.items.length && <small>No subfolders.</small>}</div></>}
    <div className="folder-actions"><button className="secondary" onClick={close}>Cancel</button><button className="primary" disabled={loading || !listing?.path || path !== listing.path} onClick={() => { if (!loading && listing?.path && path === listing.path) onSelect(listing.path); }}>Use this folder</button></div>
  </section>;
}

export function OptionsPage({ api }) {
  const [folders, setFolders] = useState(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState('');
  const [message, setMessage] = useState('');
  const [browsing, setBrowsing] = useState('');
  const [retry, setRetry] = useState(0);
  useEffect(() => {
    const controller = new AbortController();
    setError('');
    api('/options', { signal: controller.signal }).then(setFolders).catch(err => { if (!controller.signal.aborted) setError(err.message); });
    return () => controller.abort();
  }, [retry]);
  async function save(e) {
    e.preventDefault(); setSaving(true); setError(''); setMessage('');
    try { setFolders(await api('/options', { method: 'POST', body: JSON.stringify(folders) })); setMessage('Folders saved on the server PC. Available to every paired device.'); }
    catch (err) { setError(err.message); }
    finally { setSaving(false); }
  }
  return <section className="options-page"><h2>Options</h2><p>Choose where to move TV shows and movies. These folders are saved on the server PC and shared across your paired devices. Deluge must see the same absolute folder paths as this PC.</p>
    {error && <p className="error-text" role="alert">{error} <button className="text-button" onClick={() => setRetry(r => r + 1)}>Reload</button></p>}
    {!folders ? <p role="status">{error ? 'Could not load options.' : 'Loading folders…'}</p> : <form onSubmit={save}>{[['tvFolder', 'TV Show folder'], ['moviesFolder', 'Movies folder']].map(([key, label]) => <div className="folder-setting" key={key}><label htmlFor={key}>{label}</label><div className="folder-path"><input id={key} value={folders[key]} disabled={saving || Boolean(browsing)} onChange={e => { setFolders({ ...folders, [key]: e.target.value }); setMessage(''); }} placeholder="Select a folder on the PC"/><button className="secondary" type="button" disabled={saving || Boolean(browsing)} onClick={() => setBrowsing(key)}>Browse PC</button></div></div>)}<button className="primary" disabled={saving || Boolean(browsing)}>{saving ? 'Saving…' : 'Save options'}</button></form>}
    {message && <p role="status">{message}</p>}
    {browsing && <FolderBrowser api={api} initialPath={folders[browsing]} onClose={() => setBrowsing('')} onSelect={path => { setFolders({ ...folders, [browsing]: path }); setBrowsing(''); setMessage(''); }}/>}
  </section>;
}

export function MoveTorrent({ api, torrent, Dialog, onClose, onMoved }) {
  const [folders, setFolders] = useState(null);
  const [moveEnabled, setMoveEnabled] = useState(false);
  const [folder, setFolder] = useState('moviesFolder');
  const [custom, setCustom] = useState('');
  const [browsing, setBrowsing] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [retry, setRetry] = useState(0);
  useEffect(() => {
    const controller = new AbortController();
    setError('');
    Promise.all([api('/options', { signal: controller.signal }), api('/status', { signal: controller.signal })]).then(([data, status]) => {
      if (controller.signal.aborted) return;
      setFolders(data); setMoveEnabled(status.torrentMoveEnabled === true);
      setFolder(data.moviesFolder ? 'moviesFolder' : data.tvFolder ? 'tvFolder' : 'custom');
    }).catch(err => { if (!controller.signal.aborted) setError(err.message); });
    return () => controller.abort();
  }, [retry]);
  async function move(e) {
    e.preventDefault();
    if (!moveEnabled) return;
    setBusy(true); setError('');
    try { const result = await api('/deluge/move', { method: 'POST', body: JSON.stringify({ torrentId: torrent.torrent_id, folder, ...(folder === 'custom' ? { destination: custom } : {}) }) }); onMoved(result.message); }
    catch (err) { setError(err.message); }
    finally { setBusy(false); }
  }
  return <Dialog label="Move torrent download" onClose={() => { if (!busy) onClose(); }}><h2>Move download</h2><p>{torrent.name || 'Torrent'}</p><p>{torrent.is_finished ? 'Deluge will move the downloaded files and keep tracking the torrent.' : 'Deluge will move the files to this folder when the download finishes.'}</p>
    {error && <p className="error-text" role="alert">{error}{!folders && <button className="text-button" onClick={() => setRetry(r => r + 1)}>Retry</button>}</p>}
    {folders && !moveEnabled && <p role="status">Folder moves are unavailable. Configure TorrentAPI and ensure Deluge sees the same absolute paths as this PC. For a remote daemon with matching shared mounts, set TORRENT_API_SHARED_FILESYSTEM=true on the server and restart Couch Cue.</p>}
    {!folders ? <p role="status">{error ? 'Could not load folders.' : 'Loading folders…'}</p> : moveEnabled && <form onSubmit={move}><label htmlFor="move-destination">Destination on the PC</label><select id="move-destination" value={folder} disabled={busy || browsing} onChange={e => setFolder(e.target.value)}><option value="moviesFolder" disabled={!folders.moviesFolder}>Movies{!folders.moviesFolder ? ' — set in Options' : ''}</option><option value="tvFolder" disabled={!folders.tvFolder}>TV Show{!folders.tvFolder ? ' — set in Options' : ''}</option><option value="custom">Another folder…</option></select>{folder === 'custom' ? <div className="folder-path"><input aria-label="Destination folder path" value={custom} disabled={busy || browsing} onChange={e => setCustom(e.target.value)} placeholder="Absolute PC folder path"/><button type="button" className="secondary" disabled={busy || browsing} onClick={() => setBrowsing(true)}>Browse PC</button></div> : <p className="folder-current">{folders[folder]}</p>}<button className="primary full" disabled={busy || browsing || !(folder === 'custom' ? custom.trim() : folders[folder])}>{busy ? 'Requesting…' : torrent.is_finished ? 'Move download' : 'Move when finished'}</button></form>}
    {browsing && <FolderBrowser api={api} initialPath={custom} onClose={() => setBrowsing(false)} onSelect={path => { setCustom(path); setBrowsing(false); }}/>}
  </Dialog>;
}
