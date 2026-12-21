import React, { useEffect, useRef, useState } from 'react';

export function BrandIcon({ src, fallback, className = '' }) {
  const [failed, setFailed] = useState(false);
  return <span className={`settings-row-ico ${className}`} aria-hidden="true">
    {!failed ? <img src={src} alt="" onError={() => setFailed(true)}/> : fallback}
  </span>;
}

export function StatusPill({ loaded, configured, pending = 'Loading…' }) {
  if (!loaded) return <span className="settings-pill is-muted">{pending}</span>;
  return <span className={`settings-pill ${configured ? '' : 'is-warn'}`}>
    <span className={`settings-dot ${configured ? '' : 'is-warn'}`}/>
    {configured ? 'Configured' : 'Setup needed'}
  </span>;
}

function SecretField({ label, idPrefix, isSet, controlled, busy, value, onChange, placeholder }) {
  // Replace, Clear, Undo and Cancel swap the field's controls, so keep focus inside it.
  const field = useRef(null);
  const switched = useRef(false);
  const choose = action => { switched.current = true; onChange({ action, value: '' }); };
  useEffect(() => {
    if (!switched.current) return;
    switched.current = false;
    field.current?.querySelector('input, button')?.focus();
  }, [value.action]);

  if (controlled) {
    return <div className="settings-field">
      <div className="settings-field-head">
        <label htmlFor={`${idPrefix}-readonly`}>{label}</label>
        <span className="settings-field-hint">Controlled by environment</span>
      </div>
      <input id={`${idPrefix}-readonly`} value={isSet ? '•••••••••••• (set via environment)' : 'Not set (controlled by environment)'} disabled/>
    </div>;
  }

  if (isSet && value.action !== 'replace') {
    if (value.action === 'clear') {
      return <div className="settings-field" role="group" aria-label={label} ref={field}>
        <div className="settings-field-head">
          <span className="settings-field-label">{label}</span>
          <span className="settings-field-hint">Pending removal</span>
        </div>
        <div className="settings-secret-bar is-clearing">
          <span>Key will be cleared when you save.</span>
          <button type="button" className="settings-mini-btn" disabled={busy} onClick={() => choose('keep')}>Undo</button>
        </div>
      </div>;
    }
    return <div className="settings-field" role="group" aria-label={label} ref={field}>
      <div className="settings-field-head">
        <span className="settings-field-label">{label}</span>
        <span className="settings-field-hint">Saved locally</span>
      </div>
      <div className="settings-secret-bar">
        <span className="settings-secret-mask">••••••••••••</span>
        <div className="settings-secret-actions">
          <button type="button" className="settings-mini-btn" disabled={busy} onClick={() => choose('replace')}>Replace</button>
          <button type="button" className="settings-mini-btn is-ghost" disabled={busy} onClick={() => choose('clear')}>Clear</button>
        </div>
      </div>
    </div>;
  }

  return <div className="settings-field" ref={field}>
    <label htmlFor={`${idPrefix}-input`}>{isSet ? `New ${label}` : label}</label>
    <div className="settings-secret-edit">
      <input
        id={`${idPrefix}-input`}
        type="password"
        autoComplete="new-password"
        aria-label={isSet ? `New ${label}` : label}
        value={value.value}
        disabled={busy}
        placeholder={placeholder}
        onChange={e => onChange({ action: 'replace', value: e.target.value })}
      />
      {isSet && <button type="button" className="settings-mini-btn is-ghost" disabled={busy} onClick={() => choose('keep')}>Cancel</button>}
    </div>
  </div>;
}

export function ProwlarrSettingsPanel({
  snapshot, canManage, busy, error, message, onRetry,
  url, setUrl, apiKey, setApiKey, ids, setIds, hosts, setHosts, indexers,
  onSave, onTest,
}) {
  const controlled = field => (snapshot?.environmentControlled || []).includes(field);
  const configured = Boolean(snapshot?.prowlarrConfigured);
  const hasAdvanced = Boolean(ids.trim() || hosts.trim() || indexers.length);
  const [advancedOpen, setAdvancedOpen] = useState(hasAdvanced);
  // Reveal saved or discovered values, but never collapse the section while someone is editing it.
  useEffect(() => { if (hasAdvanced) setAdvancedOpen(true); }, [snapshot, indexers]);

  return <section className="settings-card" aria-label="Prowlarr settings">
    <div className="settings-card-head">
      <div className="settings-card-head-left">
        <BrandIcon src="/prowlarr.svg" fallback="P" className="is-brand"/>
        <div>
          <h2>Prowlarr</h2>
          <p>Searches your torrent indexers for movies and TV seasons.</p>
        </div>
      </div>
      <StatusPill loaded={Boolean(snapshot)} configured={configured} pending={error ? 'Unavailable' : 'Loading…'}/>
    </div>

    {error && <p className="error-text" role="alert">{error}{!snapshot && <button type="button" className="text-button" onClick={onRetry}>Retry</button>}</p>}
    {!snapshot ? <p className="settings-status is-muted" role="status">{error ? 'Could not load connections.' : 'Loading connections…'}</p> : <>
      {!canManage ? <>
        <p className="notice">Set up connections in Settings on the computer running Couch Cue.</p>
        <p className="settings-status is-muted">Prowlarr: {configured ? 'configured' : 'setup needed'} · Current release source: {snapshot.effectiveReleaseProvider === 'prowlarr' ? 'Prowlarr' : 'YTS'}.</p>
      </> : <>
        <div className="settings-field">
          <label htmlFor="integration-url">Prowlarr URL{controlled('prowlarrUrl') && <span className="settings-field-hint">Controlled by environment</span>}</label>
          <input id="integration-url" type="url" value={url} disabled={busy || controlled('prowlarrUrl')} onChange={e => setUrl(e.target.value)} placeholder="http://localhost:9696"/>
        </div>

        <SecretField
          label="Prowlarr API key"
          idPrefix="integration-prowlarrApiKey"
          isSet={Boolean(snapshot.prowlarrApiKeySet)}
          controlled={controlled('prowlarrApiKey')}
          busy={busy}
          value={apiKey}
          onChange={setApiKey}
          placeholder="Paste Prowlarr API key"
        />

        <details className="settings-advanced" open={advancedOpen} onToggle={e => setAdvancedOpen(e.currentTarget.open)}>
          <summary><span className="settings-advanced-mark" aria-hidden="true">▸</span>Advanced indexer options (Indexer IDs, private redirect hosts)</summary>
          <div className="settings-advanced-body">
            <div className="settings-field">
              <label htmlFor="integration-indexers">Indexer IDs (optional)</label>
              <input id="integration-indexers" value={ids} disabled={busy} onChange={e => setIds(e.target.value)} placeholder="All enabled torrent indexers"/>
              <small>Separate IDs with commas; leave blank for all enabled torrent indexers.</small>
              {indexers.length > 0 && <small>Available: {indexers.map(i => `${i.name} (${i.id})`).join(', ')}</small>}
            </div>
            <div className="settings-field">
              <label htmlFor="integration-hosts">Allowed private redirect hosts (advanced)</label>
              <input id="integration-hosts" value={hosts} disabled={busy} onChange={e => setHosts(e.target.value)} placeholder="Optional hostnames, separated by commas"/>
              <small>Only add private network tracker hosts you trust.</small>
            </div>
          </div>
        </details>

        <div className="settings-actions">
          <button type="button" className="primary" disabled={busy} onClick={onSave}>Save Prowlarr</button>
          <button type="button" className="secondary" disabled={busy} onClick={onTest}>Test Prowlarr</button>
        </div>
        <small style={{ color: 'var(--muted)', fontSize: 12 }}>Testing saves your settings first, then checks the saved configuration.</small>
      </>}
    </>}
    {busy && <p className="settings-status is-muted" role="status">Saving connection settings…</p>}
    {message && <p className="settings-status" role="status">{message}</p>}
  </section>;
}

export function TmdbSettingsPanel({
  snapshot, canManage, busy, error, message, onRetry,
  token, setToken, onSave, onTest,
}) {
  const controlled = field => (snapshot?.environmentControlled || []).includes(field);
  const configured = Boolean(snapshot?.tmdbConfigured);

  return <section className="settings-card" aria-label="TMDB settings">
    <div className="settings-card-head">
      <div className="settings-card-head-left">
        <BrandIcon src="/tmdb.svg" fallback="T" className="is-brand is-tmdb"/>
        <div>
          <h2>TMDB catalog</h2>
          <p>Supplies movie discovery, posters, ratings, and genre filters with either release source.</p>
        </div>
      </div>
      <StatusPill loaded={Boolean(snapshot)} configured={configured} pending={error ? 'Unavailable' : 'Loading…'}/>
    </div>

    {error && <p className="error-text" role="alert">{error}{!snapshot && <button type="button" className="text-button" onClick={onRetry}>Retry</button>}</p>}
    {!snapshot ? <p className="settings-status is-muted" role="status">{error ? 'Could not load connections.' : 'Loading connections…'}</p> : <>
      {!canManage ? <>
        <p className="notice">Set up connections in Settings on the computer running Couch Cue.</p>
        <p className="settings-status is-muted">TMDB: {configured ? 'configured' : 'setup needed'}.</p>
      </> : <>
        <SecretField
          label="TMDB API key or Read Access Token"
          idPrefix="integration-tmdbReadAccessToken"
          isSet={Boolean(snapshot.tmdbReadAccessTokenSet)}
          controlled={controlled('tmdbReadAccessToken')}
          busy={busy}
          value={token}
          onChange={setToken}
          placeholder="Paste TMDB v3 API key or Read Access Token"
        />
        <small style={{ color: 'var(--muted)', fontSize: 12, lineHeight: 1.55 }}>Accepts the API Key (v3 auth) or API Read Access Token from your TMDB account. Testing saves first, then verifies the key against TMDB.</small>
        <div className="settings-actions">
          <button type="button" className="primary" disabled={busy} onClick={onSave}>Save TMDB</button>
          <button type="button" className="secondary" disabled={busy} onClick={onTest}>Test TMDB</button>
        </div>
      </>}
    </>}
    {busy && <p className="settings-status is-muted" role="status">Saving connection settings…</p>}
    {message && <p className="settings-status" role="status">{message}</p>}
  </section>;
}
