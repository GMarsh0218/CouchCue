import React, { useEffect, useRef, useState } from 'react';

export default function GuestInvites({ api, canManageFolders }) {
  const [links, setLinks] = useState(null);
  const [label, setLabel] = useState('');
  const [created, setCreated] = useState(null);
  const [refresh, setRefresh] = useState(0);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [message, setMessage] = useState('');
  const urlInput = useRef(null);

  useEffect(() => {
    if (!canManageFolders) return;
    const controller = new AbortController();
    const { signal } = controller;
    setBusy(true);
    setError('');
    api('/invites', { signal }).then(data => {
      if (signal.aborted) return;
      setLinks(data);
      setCreated(previous => data.items.some(item => item.inviteId === previous?.inviteId) ? previous : null);
    }).catch(err => {
      if (!signal.aborted) setError(err.message);
    }).finally(() => {
      if (!signal.aborted) setBusy(false);
    });
    return () => controller.abort();
  }, [api, canManageFolders, refresh]);

  async function update(invite) {
    if (busy || (!invite && !links?.lanBaseUrl)) return;
    if (invite && !window.confirm(`Revoke suggestion link for ${invite.label}? Anyone using that link will lose access immediately.`)) return;
    setBusy(true);
    setError('');
    setMessage('');
    try {
      if (invite) {
        await api('/invites/revoke', { method: 'POST', body: JSON.stringify({ inviteId: invite.inviteId }) });
        setLinks(current => current ? { ...current, items: current.items.filter(item => item.inviteId !== invite.inviteId) } : current);
        if (created?.inviteId === invite.inviteId) setCreated(null);
        setMessage('Link revoked.');
      } else {
        const name = label.trim();
        const { token, lanBaseUrl, lanError, ...item } = await api('/invites', {
          method: 'POST', body: JSON.stringify(name ? { label: name } : {})
        });
        setLinks(current => ({ items: [item, ...(current?.items || [])], lanBaseUrl, lanError }));
        const suffix = name ? `&name=${encodeURIComponent(name)}` : '';
        setCreated(lanBaseUrl ? {
          inviteId: item.inviteId,
          url: `${lanBaseUrl.replace(/\/$/, '')}/#suggest=${encodeURIComponent(token)}${suffix}`
        } : null);
        setLabel('');
      }
    } catch (err) { setError(err.message); }
    finally { setBusy(false); }
  }

  async function copyLink() {
    setMessage('');
    try {
      await navigator.clipboard.writeText(created.url);
    } catch {
      urlInput.current?.select();
      if (!document.execCommand?.('copy')) {
        setMessage('Select the link and copy it manually.');
        return;
      }
    }
    setMessage('Link copied.');
  }

  return <section className="paired-devices guest-invites">
    <div className="device-row">
      <h3>Suggestion links</h3>
      {canManageFolders && <button className="secondary" disabled={busy} onClick={() => setRefresh(n => n + 1)}>Refresh</button>}
    </div>
    {!canManageFolders ? <p>Create and revoke suggestion links in Settings on the computer running Couch Cue.</p> : <>
      <p>Create a link for someone on your home Wi-Fi to browse and suggest titles without starting downloads.</p>
      {error && <p className="error-text" role="alert">{error}</p>}
      {links && (!links.lanBaseUrl || links.lanError) && <p role="alert" className="notice">{links.lanError || 'Connect this computer to Wi-Fi or Ethernet and refresh to share links on your home network.'}</p>}
      <form className="guest-form" onSubmit={event => { event.preventDefault(); update(); }}>
        <label htmlFor="guest-invite-name">Prefill guest name (optional)</label>
        <input id="guest-invite-name" maxLength={40} placeholder="e.g. Alex" value={label} disabled={busy || !links?.lanBaseUrl} onChange={event => setLabel(event.target.value)}/>
        <small>If entered, their name is prefilled when they open the link and used to label this link below.</small>
        <button className="primary" disabled={busy || !links?.lanBaseUrl}>Create suggestion link</button>
      </form>
      {created && <div className="invite-created">
        <div className="invite-url-row">
          <input ref={urlInput} aria-label="Suggestion link" readOnly value={created.url} onFocus={event => event.target.select()}/>
          <button className="secondary" onClick={copyLink}>Copy link</button>
        </div>
        <p>Copy this link now. For security, the full link is not shown again after you leave this page.</p>
      </div>}
      <p role="status">{busy ? 'Updating links…' : message}</p>
      {!busy && !error && links && !links.items.length && <p>No active suggestion links.</p>}
      {links?.items.map(invite => <div className="device-row" key={invite.inviteId}>
        <div><strong>{invite.label}</strong>
          <p>Created {new Date(invite.createdAt).toLocaleString()}</p>
          <p>Last used {invite.lastSeenAt ? new Date(invite.lastSeenAt).toLocaleString() : 'Never'}</p>
        </div>
        <button className="secondary" disabled={busy} aria-label={`Revoke suggestion link for ${invite.label}`} onClick={() => update(invite)}>Revoke link</button>
      </div>)}
    </>}
  </section>;
}
