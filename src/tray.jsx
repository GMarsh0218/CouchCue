import React, { useEffect, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { OptionsPage } from './FolderOptions';
import './tray.css';

const bridge = window.couchTray;
const api = (path, options = {}) => bridge.request(path, { method: options.method, body: options.body });

export function QrCode({ bits }) {
  const size = Math.sqrt(bits.length);
  if (!Number.isInteger(size) || size < 21 || !/^[01]+$/.test(bits)) return null;
  const modules = [...bits].flatMap((bit, index) => bit === '1' ? [`M${index % size + 4},${Math.floor(index / size) + 4}h1v1h-1z`] : []);
  return <svg className="qr" viewBox={`0 0 ${size + 8} ${size + 8}`} role="img" aria-label="Scan to open Couch Cue on your phone" shapeRendering="crispEdges"><rect width="100%" height="100%" fill="white"/><path d={modules.join('')} fill="#10291e"/></svg>;
}

function TrayApp() {
  const [state, setState] = useState({ ready: false, view: 'connect' });
  const [view, setView] = useState('connect');
  const [message, setMessage] = useState('');
  useEffect(() => {
    if (!bridge) { setState(current => ({ ...current, error: 'Open this window from the Couch Cue desktop app.' })); return; }
    let received = false;
    const apply = value => { setState(value); setView(value.view); };
    const unsubscribe = bridge.onState(value => { received = true; apply(value); });
    bridge.getState().then(value => { if (!received) apply(value); }).catch(error => setMessage(error.message));
    return unsubscribe;
  }, []);
  async function copy(value, label) {
    try { await bridge.copy(value); setMessage(`${label} copied.`); }
    catch (error) { setMessage(error.message); }
  }
  return <div className="tray-app">
    <header><div className="tray-brand"><img src="./couch-cue.svg" alt=""/><span>Couch <b>Cue</b><sup>®</sup></span></div><span className={`tray-status ${state.ready ? 'online' : ''}`} role="status"><i/>{state.shuttingDown ? 'Stopping…' : state.error ? 'Needs attention' : state.ready ? 'Running on this PC' : 'Starting…'}</span></header>
    <nav aria-label="Desktop navigation">{[['connect', 'Connect phone'], ['settings', 'Settings']].map(([id, label]) => <button key={id} aria-current={view === id ? 'page' : undefined} onClick={() => { setView(id); setMessage(''); }}>{label}</button>)}</nav>
    <main>
      {state.error && <div className="tray-error" role="alert">{state.error}</div>}
      {view === 'connect' ? <section className="connect-panel">
        <h1>Scan to open Couch Cue<br/>on your phone.</h1>
        <p>Point your phone’s camera at the QR code, then tap the link.</p>
        <div className="qr-card">{state.qr ? <QrCode bits={state.qr}/> : <div className="qr-placeholder" role="status">{state.phoneError ? 'Phone connection unavailable' : state.error ? 'Connection unavailable' : 'Preparing your connection…'}</div>}</div>
        {state.phoneLink && <button className="phone-link" onClick={() => copy(state.phoneLink, 'Phone link')} title="Copy phone link">{state.phoneLink}</button>}
        {state.phoneError && <p className="error-text" role="alert">{state.phoneError}</p>}
        <div className="pairing-card"><div><label htmlFor="connect-code">YOUR CONNECT CODE</label><input id="connect-code" readOnly value={state.code || 'Starting…'} onFocus={event => event.target.select()}/></div></div>
        <p className="wifi-note">Keep your phone and PC on the same Wi-Fi.<br/>Enter this code in <strong>Connect computer</strong> on your phone.</p>
        <button className="primary" disabled={!state.ready} onClick={() => bridge.openApp().catch(error => setMessage(error.message))}>Open Couch Cue on this PC <span aria-hidden="true">↗</span></button>
      </section> : state.ready ? <OptionsPage api={api} canManageFolders chooseFolder={bridge.chooseFolder}/> : <p role="status">{state.error ? 'Settings are unavailable until Couch Cue starts.' : 'Waiting for Couch Cue to start…'}</p>}
      {message && <p className="tray-message" role="status">{message}</p>}
    </main>
    <footer><span className="footer-dot"/>Closing this window keeps Couch Cue running in your tray.</footer>
  </div>;
}

createRoot(document.getElementById('root')).render(<TrayApp/>);
