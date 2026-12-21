import React, { useEffect, useState } from 'react';

export function PairedDevices({ api, status, onForget, onDisconnect, onCountChange }) {
  const [devices, setDevices] = useState([]);
  const [refresh, setRefresh] = useState(0);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const local = status.canManageFolders === true;

  useEffect(() => {
    if (!local) return;
    const controller = new AbortController();
    const { signal } = controller;
    setBusy(true); setError('');
    api('/devices', { signal })
      .then(data => {
        if (!signal.aborted) {
          setDevices(data.items);
          onCountChange?.(data.items.length);
        }
      })
      .catch(err => { if (!signal.aborted) setError(err.message); })
      .finally(() => { if (!signal.aborted) setBusy(false); });
    return () => controller.abort();
  }, [api, local, refresh, onCountChange]);

  async function remove(device) {
    if (device && !window.confirm(`Revoke access for ${device.label}? That device will be signed out immediately and will need the connection code to reconnect.`)) return;
    setBusy(true); setError('');
    try {
      if (!device) return await onForget();
      await api('/devices/revoke', { method: 'POST', body: JSON.stringify({ deviceId: device.deviceId }) });
      if (device.deviceId === status.currentDevice?.deviceId) onDisconnect();
      setDevices(items => {
        const next = items.filter(item => item.deviceId !== device.deviceId);
        onCountChange?.(next.length);
        return next;
      });
    } catch (err) { setError(err.message); }
    finally { setBusy(false); }
  }

  return <section className="settings-card paired-devices">
    <div className="settings-card-head">
      <div>
        <h3>Paired devices</h3>
        <p>{local ? 'Browsers signed in with your connection code.' : 'Manage other paired devices in Settings on the server PC.'}</p>
      </div>
      {local && <button type="button" className="secondary" disabled={busy} onClick={() => setRefresh(n => n + 1)}>Refresh</button>}
    </div>
    {error && <p role="alert" className="error-text">{error}</p>}
    {local ? <>
      {busy && <p className="settings-status is-muted" role="status">Updating devices…</p>}
      {!busy && !error && !devices.length && <p className="settings-status is-muted">No remembered devices.</p>}
      {devices.length > 0 && <div>
        {devices.map(device => <div className="device-row" key={device.deviceId}>
          <div><strong>{device.label}</strong>
            <p>Paired {new Date(device.createdAt).toLocaleString()}</p>
            <p>Last seen {new Date(device.lastSeenAt).toLocaleString()}</p>
          </div>
          <button type="button" className="secondary danger" disabled={busy} aria-label={`Revoke access for ${device.label}`} onClick={() => remove(device)}>Revoke access</button>
        </div>)}
      </div>}
    </> : <>
      {status.authMode === 'device' && <div className="device-row">
        <strong>{status.currentDevice?.label}</strong>
        <button type="button" className="secondary danger" disabled={busy} onClick={() => remove()}>Forget this device</button>
      </div>}
    </>}
  </section>;
}
