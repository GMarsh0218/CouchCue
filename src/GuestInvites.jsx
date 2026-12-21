import React, { useEffect, useMemo, useRef, useState } from 'react';

function selectUrl(input) {
  if (!input) return;
  input.focus({ preventScroll: true });
  input.select();
  input.setSelectionRange?.(0, input.value.length);
}

function copyWithRange(text, container) {
  const selection = window.getSelection?.();
  if (!selection || !document.createRange || !document.execCommand) return false;
  const host = container || document.body;
  const span = document.createElement('span');
  span.textContent = text;
  span.style.cssText = 'position:fixed;left:-9999px;top:0;user-select:text;-webkit-user-select:text';
  host.appendChild(span);
  try {
    const range = document.createRange();
    range.selectNodeContents(span);
    selection.removeAllRanges();
    selection.addRange(range);
    return document.execCommand('copy');
  } finally {
    selection.removeAllRanges();
    span.remove();
  }
}

function LinkIcon() {
  return <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
    <path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71"/>
    <path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71"/>
  </svg>;
}

function QrCode({ bits, label }) {
  const svg = useMemo(() => {
    if (typeof bits !== 'string') return null;
    const side = Math.round(Math.sqrt(bits.length));
    if (side < 21 || side * side !== bits.length || /[^01]/.test(bits)) return null;
    const quiet = 4;
    const total = side + quiet * 2;
    let d = '';
    for (let y = 0; y < side; y++) {
      let x = 0;
      while (x < side) {
        if (bits[y * side + x] === '1') {
          const start = x;
          while (x < side && bits[y * side + x] === '1') x++;
          d += `M${start + quiet} ${y + quiet}h${x - start}v1h-${x - start}z`;
        } else {
          x++;
        }
      }
    }
    return { total, d };
  }, [bits]);

  if (!svg) return null;
  return <div className="qr-card">
    <svg viewBox={`0 0 ${svg.total} ${svg.total}`} role="img" aria-label={label} shapeRendering="crispEdges">
      <rect width={svg.total} height={svg.total} fill="#ffffff"/>
      <path d={svg.d} fill="#10291e"/>
    </svg>
  </div>;
}

export function CreateSuggestionLink({ api, Dialog, onManageLinks }) {
  const [open, setOpen] = useState(false);
  const [links, setLinks] = useState(null);
  const [label, setLabel] = useState('');
  const [created, setCreated] = useState(null);
  const [refresh, setRefresh] = useState(0);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [message, setMessage] = useState('');
  const urlInput = useRef(null);

  useEffect(() => {
    if (!open) return;
    const controller = new AbortController();
    const { signal } = controller;
    setBusy(true);
    setError('');
    api('/invites', { signal }).then(data => {
      if (!signal.aborted) setLinks(data);
    }).catch(err => {
      if (!signal.aborted) setError(err.message);
    }).finally(() => {
      if (!signal.aborted) setBusy(false);
    });
    return () => controller.abort();
  }, [api, open, refresh]);

  function openDialog() {
    setCreated(null);
    setLabel('');
    setError('');
    setMessage('');
    setOpen(true);
  }

  function closeDialog() {
    setOpen(false);
    setCreated(null);
    setLabel('');
    setError('');
    setMessage('');
  }

  async function createLink(event) {
    event.preventDefault();
    if (busy || !links?.lanBaseUrl) return;
    setBusy(true);
    setError('');
    setMessage('');
    try {
      const name = label.trim();
      const { token, lanBaseUrl, lanError, shareUrl, qrBits, qrError, ...item } = await api('/invites', {
        method: 'POST', body: JSON.stringify(name ? { label: name } : {})
      });
      setLinks(current => ({ items: [item, ...(current?.items || [])], lanBaseUrl, lanError }));
      const suffix = name ? `&name=${encodeURIComponent(name)}` : '';
      const url = shareUrl || (lanBaseUrl ? `${lanBaseUrl.replace(/\/$/, '')}/#suggest=${encodeURIComponent(token)}${suffix}` : '');
      if (url) {
        setCreated({
          inviteId: item.inviteId,
          name,
          url,
          qrBits: qrBits || '',
          qrError: qrError || '',
        });
        setLabel('');
      }
    } catch (err) { setError(err.message); }
    finally { setBusy(false); }
  }

  async function copyLink() {
    if (!created?.url) return;
    setMessage('');
    if (navigator.clipboard?.writeText) {
      try {
        await navigator.clipboard.writeText(created.url);
        setMessage('Link copied.');
        return;
      } catch {}
    }
    selectUrl(urlInput.current);
    const container = urlInput.current?.closest('.overlay');
    if (document.execCommand?.('copy') || copyWithRange(created.url, container)) {
      setMessage('Link copied.');
      return;
    }
    selectUrl(urlInput.current);
    setMessage('Select the link and copy it manually.');
  }

  const activeCount = links?.items?.length || 0;

  return <>
    <button type="button" className="primary inbox-share-trigger" onClick={openDialog}>
      <LinkIcon/>
      Share link
    </button>
    {open && <Dialog label={created ? 'Suggestion link QR code' : 'Share a suggestion link'} onClose={closeDialog}>
      {created ? <div className="invite-qr-dialog">
        <h2>{created.name ? `Link for ${created.name}` : 'Link ready'}</h2>
        <p>Scan on a phone on your home Wi-Fi, or copy the link.</p>
        {created.qrBits
          ? <QrCode bits={created.qrBits} label={created.name ? `QR code for suggestion link for ${created.name}` : 'QR code for suggestion link'}/>
          : <p className="notice" role="alert">{created.qrError || 'QR code unavailable. Copy the link below instead.'}</p>}
        <div className="invite-url-row">
          <input ref={urlInput} aria-label="Suggestion link" readOnly value={created.url} onFocus={event => selectUrl(event.target)}/>
          <button type="button" className="primary" onClick={copyLink}>Copy</button>
        </div>
        <p className="invite-qr-status" role="status">{message}</p>
        <p className="invite-qr-note">Shown once for security. Revoke anytime in Settings.</p>
        <button type="button" className="secondary full" onClick={closeDialog}>Done</button>
      </div> : <div className="share-dialog">
        <h2>Share a suggestion link</h2>
        <p>Let someone on your home Wi-Fi suggest titles. Suggestions never start downloads.</p>
        {error && <p className="error-text" role="alert">{error}</p>}
        {links && (!links.lanBaseUrl || links.lanError) && <p role="alert" className="notice">{links.lanError || 'Connect the computer to Wi-Fi or Ethernet and refresh to share links on your home network.'} <button type="button" disabled={busy} onClick={() => setRefresh(n => n + 1)}>Refresh</button></p>}
        <form className="guest-form" onSubmit={createLink}>
          <label htmlFor="guest-invite-name">Guest name (optional)</label>
          <input id="guest-invite-name" maxLength={40} placeholder="e.g. Alex" value={label} disabled={busy || !links?.lanBaseUrl} onChange={event => setLabel(event.target.value)}/>
          <div className="share-dialog-foot">
            {onManageLinks && <button type="button" className="text-button" onClick={() => { closeDialog(); onManageLinks(); }}>Manage active links{activeCount > 0 ? ` (${activeCount})` : ''}</button>}
            <button className="primary" disabled={busy || !links?.lanBaseUrl}>{busy && !links ? 'Checking network…' : busy ? 'Creating link…' : 'Create link'}</button>
          </div>
        </form>
      </div>}
    </Dialog>}
  </>;
}

export default function GuestInvites({ api, onOpenInbox, onCountChange }) {
  const [links, setLinks] = useState(null);
  const [refresh, setRefresh] = useState(0);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [message, setMessage] = useState('');

  useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    setBusy(true);
    setError('');
    api('/invites', { signal }).then(data => {
      if (!signal.aborted) {
        setLinks(data);
        onCountChange?.(data.items?.length || 0);
      }
    }).catch(err => {
      if (!signal.aborted) setError(err.message);
    }).finally(() => {
      if (!signal.aborted) setBusy(false);
    });
    return () => controller.abort();
  }, [api, refresh, onCountChange]);

  async function revoke(invite) {
    if (busy) return;
    if (!window.confirm(`Revoke suggestion link for ${invite.label}? Anyone using that link will lose access immediately.`)) return;
    setBusy(true);
    setError('');
    setMessage('');
    try {
      await api('/invites/revoke', { method: 'POST', body: JSON.stringify({ inviteId: invite.inviteId }) });
      setLinks(current => {
        if (!current) return current;
        const nextItems = current.items.filter(item => item.inviteId !== invite.inviteId);
        onCountChange?.(nextItems.length);
        return { ...current, items: nextItems };
      });
      setMessage('Link revoked.');
    } catch (err) { setError(err.message); }
    finally { setBusy(false); }
  }

  return <section className="settings-card paired-devices guest-invites">
    <div className="settings-card-head">
      <div>
        <h3>Suggestion links</h3>
        <p>Active links let people on your home Wi-Fi suggest titles without starting downloads. Create new links in Inbox.</p>
      </div>
      <div className="settings-actions">
        {onOpenInbox && <button type="button" className="secondary" onClick={onOpenInbox}>Create link in Inbox</button>}
        <button type="button" className="secondary" disabled={busy} onClick={() => setRefresh(n => n + 1)}>Refresh</button>
      </div>
    </div>
    {error && <p className="error-text" role="alert">{error}</p>}
    {(busy || message) && <p className="settings-status is-muted" role="status">{busy ? 'Updating links…' : message}</p>}
    {!busy && !error && links && !links.items.length && <p className="settings-status is-muted">No active suggestion links.</p>}
    {links?.items.length > 0 && <div>
      {links.items.map(invite => <div className="device-row" key={invite.inviteId}>
        <div><strong>{invite.label}</strong>
          <p>Created {new Date(invite.createdAt).toLocaleString()}</p>
          <p>Last used {invite.lastSeenAt ? new Date(invite.lastSeenAt).toLocaleString() : 'Never'}</p>
        </div>
        <button type="button" className="secondary danger" disabled={busy} aria-label={`Revoke suggestion link for ${invite.label}`} onClick={() => revoke(invite)}>Revoke link</button>
      </div>)}
    </div>}
  </section>;
}
