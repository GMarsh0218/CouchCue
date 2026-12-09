import React, { useEffect, useState } from 'react';

const emptySecret = () => ({ action: 'keep', value: '' });

export function IntegrationSettings({ api, canManageIntegrations = false, onSaved }) {
  const [snapshot, setSnapshot] = useState(null);
  const [url, setUrl] = useState('');
  const [provider, setProvider] = useState('auto');
  const [ids, setIds] = useState('');
  const [hosts, setHosts] = useState('');
  const [key, setKey] = useState(emptySecret);
  const [token, setToken] = useState(emptySecret);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [message, setMessage] = useState('');
  const [indexers, setIndexers] = useState([]);
  const [retry, setRetry] = useState(0);

  function apply(data) {
    setSnapshot(data);
    setProvider(data.releaseProvider || 'auto');
    setUrl(data.prowlarrUrl || '');
    setIds((data.prowlarrIndexerIds || []).join(', '));
    setHosts((data.prowlarrRedirectHosts || []).join(', '));
    setKey(emptySecret()); setToken(emptySecret());
  }
  useEffect(() => {
    const controller = new AbortController();
    api('/integrations', { signal: controller.signal }).then(data => { if (!controller.signal.aborted) apply(data); })
      .catch(err => { if (!controller.signal.aborted) setError(err.message); });
    return () => controller.abort();
  }, [retry]);

  const controlled = field => (snapshot?.environmentControlled || []).includes(field);
  function payload() {
    const parts = ids.trim() ? ids.split(',').map(x => x.trim()) : [];
    if (parts.some(x => !/^[1-9]\d*$/.test(x) || !Number.isSafeInteger(Number(x))) || parts.length > 100) throw new Error('Enter valid positive indexer IDs separated by commas.');
    const values = { prowlarrIndexerIds: parts.map(Number), prowlarrRedirectHosts: hosts.trim() ? hosts.split(',').map(x => x.trim()) : [] };
    values.releaseProvider = provider;
    if (!controlled('prowlarrUrl')) values.prowlarrUrl = url.trim();
    if (!controlled('prowlarrApiKey')) values.prowlarrApiKey = key.action === 'replace' ? { action: 'replace', value: key.value } : { action: key.action };
    if (!controlled('tmdbReadAccessToken')) values.tmdbReadAccessToken = token.action === 'replace' ? { action: 'replace', value: token.value } : { action: token.action };
    return values;
  }
  async function save() {
    const values = payload();
    const result = await api('/integrations', { method: 'POST', body: JSON.stringify(values) });
    apply(result);
    onSaved?.();
    return result;
  }
  async function run(provider) {
    setBusy(true); setError(''); setMessage('');
    try {
      await save();
      if (!provider) { setMessage('Connection settings saved.'); return; }
      const result = await api('/integrations/test', { method: 'POST', body: JSON.stringify({ provider }) });
      if (provider === 'prowlarr') {
        setIndexers(result.indexers || []);
        setMessage(`Prowlarr connection succeeded${result.version ? ` (version ${result.version})` : ''}. ${(result.warnings || []).join(' ')}`);
      } else setMessage('TMDB connection succeeded.');
    } catch (err) { setError(err.message); }
    finally { setBusy(false); }
  }
  function credential(label, field, value, setter, isSet) {
    return <div className="folder-setting"><label htmlFor={`integration-${field}-action`}>{label} {isSet ? '(set)' : '(not set)'}{controlled(field) ? ' — controlled by environment' : ''}</label>
      <select id={`integration-${field}-action`} value={value.action} disabled={busy || controlled(field)} onChange={e => setter({ action: e.target.value, value: '' })}>
        <option value="keep">Keep current</option><option value="replace">Replace</option><option value="clear">Clear</option>
      </select>
      {value.action === 'replace' && <input type="password" autoComplete="new-password" aria-label={`New ${label}`} value={value.value} disabled={busy || controlled(field)} onChange={e => setter({ ...value, value: e.target.value })}/>}
    </div>;
  }
  return <section aria-label="Connection settings"><h3>Connections</h3>
    {error && <p className="error-text" role="alert">{error}{!snapshot && <button type="button" className="text-button" onClick={() => { setError(''); setRetry(x => x + 1); }}>Retry</button>}</p>}
    {!snapshot ? <p role="status">{error ? 'Could not load connections.' : 'Loading connections…'}</p> : <>
      <p>Prowlarr: {snapshot.prowlarrConfigured ? 'configured' : 'setup needed'} · TMDB: {snapshot.tmdbConfigured ? 'configured' : 'setup needed'}</p>
      <p>Current release source: {snapshot.effectiveReleaseProvider === 'prowlarr' ? 'Prowlarr' : 'YTS'}. YTS provides movies; TV downloads need Prowlarr or a manual magnet.</p>
      {!canManageIntegrations ? <p className="notice">Set up connections in Settings on the computer running Couch Cue.</p> : <>
        <div className="folder-setting"><label htmlFor="integration-provider">Release source</label><select id="integration-provider" value={provider} disabled={busy} onChange={e => setProvider(e.target.value)}><option value="auto">Automatic</option><option value="yts">YTS</option><option value="prowlarr">Prowlarr</option></select><small>Automatic uses configured Prowlarr while it is reachable, otherwise YTS. YTS needs no API key or TMDB setup. Save to apply, then return to Discover.</small></div>
        <div className="folder-setting"><label htmlFor="integration-url">Prowlarr URL{controlled('prowlarrUrl') ? ' — controlled by environment' : ''}</label><input id="integration-url" type="url" value={url} disabled={busy || controlled('prowlarrUrl')} onChange={e => setUrl(e.target.value)} placeholder="http://localhost:9696"/></div>
        {credential('Prowlarr API key', 'prowlarrApiKey', key, setKey, snapshot.prowlarrApiKeySet)}
        <div className="folder-setting"><label htmlFor="integration-indexers">Indexer IDs (optional)</label><input id="integration-indexers" value={ids} disabled={busy} onChange={e => setIds(e.target.value)} placeholder="All enabled torrent indexers"/><small>Separate IDs with commas; leave blank for all enabled torrent indexers.</small>{indexers.length > 0 && <small>Available: {indexers.map(i => `${i.name} (${i.id})`).join(', ')}</small>}</div>
        <div className="folder-setting"><label htmlFor="integration-hosts">Allowed private redirect hosts (advanced)</label><input id="integration-hosts" value={hosts} disabled={busy} onChange={e => setHosts(e.target.value)} placeholder="Optional hostnames, separated by commas"/><small>Only add private network tracker hosts you trust.</small></div>
        {credential('TMDB API key or Read Access Token', 'tmdbReadAccessToken', token, setToken, snapshot.tmdbReadAccessTokenSet)}
        <p>Accepts the API Key (v3 auth) or API Read Access Token from your TMDB account. Choose Replace, paste it, then Save connections or Test TMDB. Configured TMDB supplies movie browsing with either release source.</p>
        <p>Testing saves these connection settings first, then tests the saved configuration.</p>
        <div className="folder-actions"><button type="button" className="primary" disabled={busy} onClick={() => run(null)}>Save connections</button><button type="button" className="secondary" disabled={busy} onClick={() => run('prowlarr')}>Test Prowlarr</button><button type="button" className="secondary" disabled={busy} onClick={() => run('tmdb')}>Test TMDB</button></div>
      </>}
    </>}
    {busy && <p role="status">Saving connection settings…</p>}{message && <p role="status">{message}</p>}
  </section>;
}
