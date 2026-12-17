import React, { useEffect, useRef, useState } from 'react';
import { IntegrationSettings } from './IntegrationSettings';
import './settings.css';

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
    <h3>{onSelect ? 'Choose a folder on the PC' : 'Browse folders on the PC'}</h3>
    <form onSubmit={e => { e.preventDefault(); browse(path); }}><label htmlFor="pc-folder-path">PC folder path</label><div className="folder-path"><input ref={pathInput} id="pc-folder-path" value={path} onChange={e => { invalidate(); setPath(e.target.value); setLoading(false); setError(''); }} placeholder="Enter an absolute PC path"/><button className="secondary" disabled={loading}>Open</button></div></form>
    {loading && <p role="status">Loading folders…</p>}
    {error && <p className="error-text" role="alert">{error}</p>}
    {listing && <><p className="folder-current">{listing.path || 'PC drives'}</p><div className="folder-list" aria-busy={loading}><button disabled={loading} onClick={() => browse('')}>PC drives</button>{listing.parent !== null && <button disabled={loading} onClick={() => browse(listing.parent)}>Parent folder</button>}{listing.items.map(item => <button key={item.path} disabled={loading} onClick={() => browse(item.path)}>{item.name} →</button>)}{!listing.items.length && <small>No subfolders.</small>}</div></>}
    <div className="folder-actions"><button className="secondary" onClick={close}>{onSelect ? 'Cancel' : 'Close'}</button>{onSelect && <button className="primary" disabled={loading || !listing?.path || path !== listing.path} onClick={() => { if (!loading && listing?.path && path === listing.path) onSelect(listing.path); }}>Use this folder</button>}</div>
  </section>;
}

function TMDBLogo() {
  const [failed, setFailed] = useState(false);
  return failed ? 'TMDB' : <img src="https://www.themoviedb.org/assets/v4/logos/v2/blue_short-8e7b30f73a4020692ccca9c88bafe5dcb6f8a62a4c6bc55cd9ba82bb2cd95f6c.svg" alt="TMDB" width="68" style={{verticalAlign: 'middle'}} onError={() => setFailed(true)}/>;
}

const settingsTabs = [['connections', 'Connections'], ['folders', 'Folders'], ['downloads', 'Downloads'], ['credits', 'Credits']];

const defaults = { tvFolder: '', moviesFolder: '', downloadFolder: '', downloadLimitKiB: 0, uploadLimitKiB: 0, maxDownloads: 3, seedingMode: 'ratio', seedRatio: 1 };
export function OptionsPage({ showAdvanced, toggleAdvanced, api, canManageFolders = false, chooseFolder, onIntegrationsChanged }) {
  const [tab, setTab] = useState('connections');
  function tabKeyDown(event, index) {
    let next;
    if (event.key === 'ArrowRight') next = (index + 1) % settingsTabs.length;
    else if (event.key === 'ArrowLeft') next = (index + settingsTabs.length - 1) % settingsTabs.length;
    else if (event.key === 'Home') next = 0;
    else if (event.key === 'End') next = settingsTabs.length - 1;
    else return;
    event.preventDefault();
    setTab(settingsTabs[next][0]);
    event.currentTarget.parentElement.children[next].focus();
  }
  const [folders, setFolders] = useState(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState('');
  const [message, setMessage] = useState('');
  const [browsing, setBrowsing] = useState('');
  const [retry, setRetry] = useState(0);
  const [libraries, setLibraries] = useState(null);
  const [finding, setFinding] = useState(false);
  const [picking, setPicking] = useState(false);
  async function browseFolder(key) {
    if (!chooseFolder) { setBrowsing(key); return; }
    setPicking(true); setError('');
    try {
      const path = await chooseFolder(folders[key]);
      if (path) edit(key, path);
    } catch (err) { setError(err.message); }
    finally { setPicking(false); }
  }
  async function findLibraries() {
    setFinding(true); setError(''); setLibraries(null);
    try { setLibraries(await api('/media-libraries')); }
    catch (err) { setError(err.message); }
    finally { setFinding(false); }
  }
  useEffect(() => {
    const controller = new AbortController();
    setError('');
    api('/options', { signal: controller.signal }).then(data => setFolders({ ...defaults, ...data })).catch(err => { if (!controller.signal.aborted) setError(err.message); });
    return () => controller.abort();
  }, [retry]);
  function edit(key, value) { setFolders(current => ({ ...current, [key]: value })); setMessage(''); }
  async function save(e) {
    e.preventDefault(); setError(''); setMessage('');
    const values = { ...folders };
    if (!canManageFolders) for (const key of ['tvFolder', 'moviesFolder', 'downloadFolder']) delete values[key];
    for (const key of ['downloadLimitKiB', 'uploadLimitKiB', 'maxDownloads']) {
      values[key] = Number(folders[key]);
      if (String(folders[key]).trim() === '' || !Number.isSafeInteger(values[key]) || values[key] < (key === 'maxDownloads' ? 1 : 0) || values[key] > (key === 'maxDownloads' ? 100 : 2097151)) {
        setTab('downloads'); setError('Enter whole numbers: speed limits must be between 0 and 2,097,151 KiB/s, and simultaneous downloads between 1 and 100.'); return;
      }
    }
    values.seedRatio = Number(folders.seedRatio);
    if (!Number.isFinite(values.seedRatio) || values.seedRatio <= 0 || values.seedRatio > 1000) { setTab('downloads'); setError('The share ratio must be greater than zero and no more than 1,000.'); return; }
    if (canManageFolders && !values.downloadFolder.trim()) { setTab('folders'); setError('Choose a download folder.'); return; }
    setSaving(true);
    try { setFolders({ ...defaults, ...await api('/options', { method: 'POST', body: JSON.stringify(values) }) }); setMessage('Settings saved on your computer. Available to every paired device.'); }
    catch (err) { setError(err.message); }
    finally { setSaving(false); }
  }
  const locked = saving || finding || picking || Boolean(browsing);
  return <section className="options-page"><h2>Settings</h2>
    <div className="settings-tabs" role="tablist" aria-label="Settings categories">{settingsTabs.map(([id, label], index) => <button key={id} type="button" role="tab" id={`settings-tab-${id}`} aria-controls={`settings-panel-${id}`} aria-selected={tab === id} tabIndex={tab === id ? 0 : -1} onClick={() => setTab(id)} onKeyDown={event => tabKeyDown(event, index)}>{label}</button>)}</div>
    <div role="tabpanel" id="settings-panel-connections" aria-labelledby="settings-tab-connections" hidden={tab !== 'connections'} tabIndex={0}>
      <IntegrationSettings api={api} canManageIntegrations={canManageFolders} onSaved={onIntegrationsChanged}/>
    </div>
    <div className="settings-credits" role="tabpanel" id="settings-panel-credits" aria-labelledby="settings-tab-credits" hidden={tab !== 'credits'} tabIndex={0}>
      <h3>Credits</h3>
      <p>Movie data from <a href="https://www.themoviedb.org" target="_blank" rel="noreferrer"><TMDBLogo/></a>.</p>
      <p>This product uses the TMDB API but is not endorsed or certified by TMDB.</p>
      <p>TV data from <a href="https://www.tvmaze.com" target="_blank" rel="noreferrer">TVmaze</a>, licensed under <a href="https://creativecommons.org/licenses/by-sa/4.0/" target="_blank" rel="noreferrer">CC BY-SA 4.0</a>.</p>
    </div>
    {error && <p className="error-text" role="alert">{error}{!folders && <button className="text-button" onClick={() => setRetry(r => r + 1)}>Reload</button>}</p>}
    {!folders ? <p role="status">{error ? 'Could not load options.' : 'Loading options…'}</p> : <form onSubmit={save} noValidate>
      <div role="tabpanel" id="settings-panel-folders" aria-labelledby="settings-tab-folders" hidden={tab !== 'folders'} tabIndex={0}>
      <h3>Folder locations</h3>
      <p>Downloads start in the download folder. Completed movies and TV shows move to their selected folders, if set. Folder changes apply to new downloads only; existing downloads keep their destination, including any folder chosen with Move download.</p>
      {!canManageFolders && <p className="notice">Folder locations are read-only here. Change them in Settings on the computer running Couch Cue.</p>}
      {[['downloadFolder', 'Download folder'], ['moviesFolder', 'Movies folder'], ['tvFolder', 'TV Show folder']].map(([key, label]) => <div className="folder-setting" key={key}><label htmlFor={key}>{label}</label><div className="folder-path"><input id={key} required={key === 'downloadFolder'} value={folders[key]} readOnly={!canManageFolders} disabled={locked} onChange={e => edit(key, e.target.value)} placeholder="Select a folder on the PC"/>{canManageFolders && <button className="secondary" type="button" disabled={locked} onClick={() => browseFolder(key)}>Browse PC</button>}</div></div>)}
      {canManageFolders && <section aria-label="Import media library folders">
        <button type="button" className="secondary" disabled={locked} onClick={findLibraries}>{finding ? 'Finding libraries...' : 'Find Jellyfin / Plex folders'}</button>
        {libraries && <><p role="status">{libraries.items.length ? 'Choose a folder below, then Save settings to keep it.' : libraries.servers.length ? 'Local server data found, but no accessible TV or movie folders were found.' : 'No local Jellyfin or Plex library data found in the supported locations.'}</p>
          {libraries.items.map((item, index) => <div className="folder-setting" key={index}><span>{item.source} · {item.name} · {item.kind === 'tvFolder' ? 'TV' : 'Movies'}</span><p className="folder-current">{item.path}</p><button type="button" className="secondary" disabled={locked} onClick={() => { edit(item.kind, item.path); setMessage('Folder selected. Save settings to keep it.'); }}>Use for {item.kind === 'tvFolder' ? 'TV' : 'Movies'}</button></div>)}
          {libraries.warnings.map((warning, index) => <p key={index} className="error-text">{warning}</p>)}
        </>}
      </section>}
      </div>
      <div role="tabpanel" id="settings-panel-downloads" aria-labelledby="settings-tab-downloads" hidden={tab !== 'downloads'} tabIndex={0}>
      <label className="torrent-advanced-toggle"><input type="checkbox" checked={showAdvanced} onChange={e => toggleAdvanced(e.target.checked)}/><span>Show detailed torrent info</span></label>
      <h3>Download limits</h3><p>Control transfer speeds and how many downloads run at once.</p>
      <div className="download-settings">{[['downloadLimitKiB', 'Download speed limit (KiB/s)', 0], ['uploadLimitKiB', 'Upload speed limit (KiB/s)', 0], ['maxDownloads', 'Simultaneous downloads', 1]].map(([key, label, min]) => <div className="folder-setting" key={key}><label htmlFor={key}>{label}</label><input id={key} type="number" required min={min} max={key === 'maxDownloads' ? 100 : 2097151} step="1" value={folders[key]} disabled={locked} onChange={e => edit(key, e.target.value)}/>{min === 0 && <small>0 means unlimited. 1 KiB/s = 1,024 bytes per second.</small>}</div>)}</div>
      <h3>Sharing</h3><p>Choose how long to share files after downloading.</p>
      <div className="folder-setting"><label htmlFor="seedingMode">After downloading</label><select id="seedingMode" value={folders.seedingMode} disabled={locked} onChange={e => edit('seedingMode', e.target.value)}><option value="ratio">Share until target ratio</option><option value="unlimited">Keep sharing</option><option value="stop">Stop sharing</option></select><small>Sharing uploads downloaded files to other people.</small></div>
      {folders.seedingMode === 'ratio' && <div className="folder-setting"><label htmlFor="seedRatio">Target share ratio</label><input id="seedRatio" type="number" required min="0" max="1000" step="any" value={folders.seedRatio} disabled={locked} onChange={e => edit('seedRatio', e.target.value)}/><small>A ratio of 1 means you have uploaded as much as you downloaded. Downloads pause at the target. Choose Resume to keep sharing beyond it.</small></div>}
      </div>
      <div className="settings-save" hidden={tab !== 'folders' && tab !== 'downloads'}><button className="primary" disabled={locked}>{saving ? 'Saving…' : 'Save settings'}</button><small>Saves folder and download preferences across both tabs.</small></div></form>}
    {message && <p role="status">{message}</p>}
    {canManageFolders && browsing && <FolderBrowser api={api} initialPath={folders[browsing]} onClose={() => setBrowsing('')} onSelect={path => { edit(browsing, path); setBrowsing(''); }}/>}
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
    try { const result = await api('/downloads/move', { method: 'POST', body: JSON.stringify({ torrentId: torrent.torrent_id, folder, ...(folder === 'custom' ? { destination: custom } : {}) }) }); onMoved(result.message); }
    catch (err) { setError(err.message); }
    finally { setBusy(false); }
  }
  return <Dialog label="Move torrent download" onClose={() => { if (!busy) onClose(); }}><h2>Move download</h2><p>{torrent.name || 'Torrent'}</p><p>{torrent.is_finished ? 'The downloaded files will move to this folder.' : 'The files will move to this folder when the download finishes.'}</p>
    {error && <p className="error-text" role="alert">{error}{!folders && <button className="text-button" onClick={() => setRetry(r => r + 1)}>Retry</button>}</p>}
    {folders && !moveEnabled && <p role="status">Folder moves are unavailable. Restart Couch Cue on your computer and try again.</p>}
    {!folders ? <p role="status">{error ? 'Could not load folders.' : 'Loading folders…'}</p> : moveEnabled && <form onSubmit={move}><label htmlFor="move-destination">Destination on the PC</label><select id="move-destination" value={folder} disabled={busy || browsing} onChange={e => setFolder(e.target.value)}><option value="moviesFolder" disabled={!folders.moviesFolder}>Movies{!folders.moviesFolder ? ' — set in Settings' : ''}</option><option value="tvFolder" disabled={!folders.tvFolder}>TV Show{!folders.tvFolder ? ' — set in Settings' : ''}</option><option value="custom">Another folder…</option></select>{folder === 'custom' ? <div className="folder-path"><input aria-label="Destination folder path" value={custom} disabled={busy || browsing} onChange={e => setCustom(e.target.value)} placeholder="Absolute PC folder path"/><button type="button" className="secondary" disabled={busy || browsing} onClick={() => setBrowsing(true)}>Browse PC</button></div> : <p className="folder-current">{folders[folder]}</p>}<button className="primary full" disabled={busy || browsing || !(folder === 'custom' ? custom.trim() : folders[folder])}>{busy ? 'Requesting…' : torrent.is_finished ? 'Move download' : 'Move when finished'}</button></form>}
    {browsing && <FolderBrowser api={api} initialPath={custom} onClose={() => setBrowsing(false)} onSelect={path => { setCustom(path); setBrowsing(false); }}/>}
  </Dialog>;
}
