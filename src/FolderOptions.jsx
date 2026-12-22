import React, { useCallback, useEffect, useRef, useState } from 'react';
import { BrandIcon, StatusPill, ProwlarrSettingsPanel, TmdbSettingsPanel } from './IntegrationSettings';
import GuestInvites from './GuestInvites';
import { PairedDevices } from './PairedDevices';
import './settings.css';

function TMDBLogo() {
  const [failed, setFailed] = useState(false);
  return failed ? 'TMDB' : <img src="/tmdb.svg" alt="TMDB" width="32" style={{ verticalAlign: 'middle', borderRadius: 4, background: '#0d253f', padding: 3 }} onError={() => setFailed(true)}/>;
}

const emptySecret = () => ({ action: 'keep', value: '' });
const defaults = { tvFolder: '', moviesFolder: '', downloadFolder: '', downloadLimitKiB: 0, uploadLimitKiB: 0, maxDownloads: 3, seedingMode: 'ratio', seedRatio: 1 };
const optionFields = {
  folders: ['tvFolder', 'moviesFolder', 'downloadFolder'],
  limits: ['downloadLimitKiB', 'uploadLimitKiB', 'maxDownloads', 'seedingMode', 'seedRatio'],
};

function SvgIco({ d }) {
  return <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d={d}/></svg>;
}

export function OptionsPage({
  requestedScreen = 'root', onScreenChange, showAdvanced, toggleAdvanced, api, canManageFolders = false, onIntegrationsChanged,
  deviceStatus, computer, themeMode = 'system', onThemeModeChange, onForget, onDisconnect, onOpenInbox,
}) {
  const showAccess = Boolean(deviceStatus?.devicePairingAvailable || deviceStatus?.guestInvitesAvailable === true);
  const screen = requestedScreen === 'access' && !showAccess ? 'root' : requestedScreen;
  const pageRef = useRef(null);
  const previousScreen = useRef(screen);

  // Options state (/options). `folders` holds the editable draft; the overview shows `savedOptions`.
  const [folders, setFolders] = useState(null);
  const [savedOptions, setSavedOptions] = useState(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState('');
  const [message, setMessage] = useState('');
  const [retry, setRetry] = useState(0);
  const [libraries, setLibraries] = useState(null);
  const [finding, setFinding] = useState(false);

  // Integrations state (/integrations)
  const [snapshot, setSnapshot] = useState(null);
  const [provider, setProvider] = useState('auto');
  const [url, setUrl] = useState('');
  const [ids, setIds] = useState('');
  const [hosts, setHosts] = useState('');
  const [prowlarrKey, setProwlarrKey] = useState(emptySecret);
  const [tmdbToken, setTmdbToken] = useState(emptySecret);
  const [intBusy, setIntBusy] = useState(false);
  const [intError, setIntError] = useState('');
  const [intMessage, setIntMessage] = useState('');
  const [indexers, setIndexers] = useState([]);
  const [intRetry, setIntRetry] = useState(0);

  // Overview counts for Paired devices & Suggestion links
  const [deviceCount, setDeviceCount] = useState(null);
  const [guestCount, setGuestCount] = useState(null);
  const [rootToast, setRootToast] = useState('');

  // Without a scope every field is refreshed. A scoped save leaves drafts on other screens alone.
  const applyIntegration = useCallback((data, scope) => {
    setSnapshot(data);
    setProvider(data.releaseProvider || 'auto');
    if (!scope || scope === 'prowlarr') {
      setUrl(data.prowlarrUrl || '');
      setIds((data.prowlarrIndexerIds || []).join(', '));
      setHosts((data.prowlarrRedirectHosts || []).join(', '));
      setProwlarrKey(emptySecret());
    }
    if (!scope || scope === 'tmdb') setTmdbToken(emptySecret());
  }, []);

  // Rows and the back button unmount when the screen changes, so hand keyboard focus on.
  useEffect(() => {
    const previous = previousScreen.current;
    previousScreen.current = screen;
    if (previous === screen) return;
    setIntMessage('');
    setMessage('');
    setRootToast('');
    // Keep load failures so every screen can still explain them and offer Retry.
    if (snapshot) setIntError('');
    if (folders) setError('');
    if (document.activeElement && document.activeElement !== document.body) return;
    pageRef.current?.querySelector(screen === 'root' ? `[data-screen="${previous}"]` : '.settings-back')?.focus();
  }, [screen]);

  useEffect(() => {
    const controller = new AbortController();
    setError('');
    api('/options', { signal: controller.signal })
      .then(data => {
        if (controller.signal.aborted) return;
        setFolders({ ...defaults, ...data });
        setSavedOptions({ ...defaults, ...data });
      })
      .catch(err => { if (!controller.signal.aborted) setError(err.message); });
    return () => controller.abort();
  }, [api, retry]);

  useEffect(() => {
    const controller = new AbortController();
    setIntError('');
    api('/integrations', { signal: controller.signal })
      .then(data => { if (!controller.signal.aborted) applyIntegration(data); })
      .catch(err => { if (!controller.signal.aborted) setIntError(err.message); });
    return () => controller.abort();
  }, [api, intRetry, applyIntegration]);

  useEffect(() => {
    const controller = new AbortController();
    if (canManageFolders && deviceStatus?.devicePairingAvailable) {
      api('/devices', { signal: controller.signal })
        .then(data => { if (!controller.signal.aborted) setDeviceCount(data.items?.length || 0); })
        .catch(() => {});
    }
    if (deviceStatus?.guestInvitesAvailable === true) {
      api('/invites', { signal: controller.signal })
        .then(data => { if (!controller.signal.aborted) setGuestCount(data.items?.length || 0); })
        .catch(() => {});
    }
    return () => controller.abort();
  }, [api, canManageFolders, deviceStatus?.devicePairingAvailable, deviceStatus?.guestInvitesAvailable]);

  const controlled = field => (snapshot?.environmentControlled || []).includes(field);

  function buildIntegrationPayload(scope) {
    if (scope === 'tmdb') {
      if (controlled('tmdbReadAccessToken')) return {};
      return { tmdbReadAccessToken: tmdbToken.action === 'replace' ? tmdbToken : { action: tmdbToken.action } };
    }
    const parts = ids.trim() ? ids.split(',').map(x => x.trim()) : [];
    if (parts.some(x => !/^[1-9]\d*$/.test(x) || !Number.isSafeInteger(Number(x))) || parts.length > 100) {
      throw new Error('Enter valid positive indexer IDs separated by commas.');
    }
    const values = {
      prowlarrIndexerIds: parts.map(Number),
      prowlarrRedirectHosts: hosts.trim() ? hosts.split(',').map(x => x.trim()) : [],
    };
    if (!controlled('prowlarrUrl')) values.prowlarrUrl = url.trim();
    if (!controlled('prowlarrApiKey')) values.prowlarrApiKey = prowlarrKey.action === 'replace' ? prowlarrKey : { action: prowlarrKey.action };
    return values;
  }

  async function saveReleaseSource(next) {
    setProvider(next);
    setIntBusy(true);
    setIntError('');
    setRootToast('');
    try {
      applyIntegration(await api('/integrations', { method: 'POST', body: JSON.stringify({ releaseProvider: next }) }), 'provider');
      onIntegrationsChanged?.();
      setRootToast('Release source saved.');
    } catch (err) {
      setProvider(snapshot?.releaseProvider || 'auto');
      setIntError(err.message);
    } finally {
      setIntBusy(false);
    }
  }

  async function saveOrTestIntegration(scope, test) {
    setIntBusy(true);
    setIntError('');
    setIntMessage('');
    try {
      const values = buildIntegrationPayload(scope);
      applyIntegration(await api('/integrations', { method: 'POST', body: JSON.stringify(values) }), scope);
      onIntegrationsChanged?.();
      if (!test) {
        setIntMessage('Connection settings saved.');
        return;
      }
      const tested = await api('/integrations/test', { method: 'POST', body: JSON.stringify({ provider: scope }) });
      if (scope === 'prowlarr') {
        setIndexers(tested.indexers || []);
        setIntMessage(`Prowlarr connection succeeded${tested.version ? ` (version ${tested.version})` : ''}. ${(tested.warnings || []).join(' ')}`.trim());
      } else {
        setIntMessage('TMDB connection succeeded.');
      }
    } catch (err) {
      setIntError(err.message);
    } finally {
      setIntBusy(false);
    }
  }

  async function findLibraries() {
    setFinding(true); setError(''); setLibraries(null);
    try { setLibraries(await api('/media-libraries')); }
    catch (err) { setError(err.message); }
    finally { setFinding(false); }
  }

  function edit(key, value) {
    setFolders(current => ({ ...current, [key]: value }));
    setMessage('');
  }

  async function saveOptions(e, scope) {
    e.preventDefault();
    if (scope === 'folders' && !canManageFolders) return;
    setError('');
    setMessage('');
    const values = Object.fromEntries(optionFields[scope].map(key => [key, folders[key]]));
    if (scope === 'folders') {
      if (!values.downloadFolder.trim()) {
        setError('Choose a download folder.');
        return;
      }
    } else {
      for (const key of ['downloadLimitKiB', 'uploadLimitKiB', 'maxDownloads']) {
        values[key] = Number(folders[key]);
        if (String(folders[key]).trim() === '' || !Number.isSafeInteger(values[key]) || values[key] < (key === 'maxDownloads' ? 1 : 0) || values[key] > (key === 'maxDownloads' ? 100 : 2097151)) {
          setError('Enter whole numbers: speed limits must be between 0 and 2,097,151 KiB/s, and simultaneous downloads between 1 and 100.');
          return;
        }
      }
      values.seedRatio = Number(folders.seedRatio);
      if (!Number.isFinite(values.seedRatio) || values.seedRatio <= 0 || values.seedRatio > 1000) {
        setError('The share ratio must be greater than zero and no more than 1,000.');
        return;
      }
    }
    setSaving(true);
    try {
      const saved = { ...savedOptions, ...await api('/options', { method: 'POST', body: JSON.stringify(values) }) };
      setSavedOptions(saved);
      setFolders(current => ({ ...current, ...Object.fromEntries(optionFields[scope].map(key => [key, saved[key]])) }));
      setMessage(scope === 'folders' ? 'Folder locations saved on your computer.' : 'Settings saved on your computer. Available to every paired device.');
    } catch (err) {
      setError(err.message);
    } finally {
      setSaving(false);
    }
  }

  function toggleTile(target) {
    onScreenChange(screen === target ? 'root' : target);
  }

  const locked = saving || finding;
  const inSub = screen !== 'root';

  // Overview computed labels. These describe saved settings, never unsaved drafts.
  const intPending = intError ? 'Unavailable' : 'Loading…';
  const optionsPending = error ? 'Unavailable' : 'Loading…';
  const effectiveSource = snapshot?.effectiveReleaseProvider === 'prowlarr' ? 'Prowlarr' : 'YTS';
  const sourceSub = !snapshot ? 'Release settings'
    : provider === 'auto' ? `Auto${indexers.length ? ` · ${indexers.length} indexers` : ''}`
      : provider === 'prowlarr' ? `Manual${indexers.length ? ` · ${indexers.length} indexers` : ''}`
        : 'Movies only';

  const tmdbReady = Boolean(snapshot?.tmdbConfigured);
  const prowlarrReady = Boolean(snapshot?.prowlarrConfigured);

  const folderCount = savedOptions ? [savedOptions.downloadFolder, savedOptions.moviesFolder, savedOptions.tvFolder].filter(v => String(v || '').trim()).length : 0;
  const folderTileVal = savedOptions ? `${folderCount} configured` : optionsPending;
  const folderTileSub = !savedOptions ? 'Download and library paths'
    : savedOptions.moviesFolder && savedOptions.tvFolder ? 'Movies & TV set'
      : savedOptions.moviesFolder ? 'Movies set'
        : savedOptions.tvFolder ? 'TV set'
          : 'Staging folder only';

  const accessParts = [];
  if (deviceStatus?.devicePairingAvailable) {
    if (canManageFolders && deviceCount !== null) accessParts.push(`${deviceCount} ${deviceCount === 1 ? 'device' : 'devices'}`);
    else if (!canManageFolders) accessParts.push(deviceStatus.authMode === 'device' ? 'This device' : 'Session');
  }
  if (deviceStatus?.guestInvitesAvailable === true && guestCount !== null) {
    accessParts.push(`${guestCount} ${guestCount === 1 ? 'link' : 'links'}`);
  }
  const accessTileVal = accessParts.length ? accessParts.join(' · ') : 'Manage access';

  const limitsSub = !savedOptions ? optionsPending : [
    savedOptions.downloadLimitKiB > 0 ? `${Number(savedOptions.downloadLimitKiB).toLocaleString()} KiB/s down` : 'Unlimited down',
    savedOptions.uploadLimitKiB > 0 ? `${Number(savedOptions.uploadLimitKiB).toLocaleString()} KiB/s up` : 'Unlimited up',
    savedOptions.seedingMode === 'ratio' ? `Ratio ${savedOptions.seedRatio}` : savedOptions.seedingMode === 'unlimited' ? 'Keep sharing' : 'Stop sharing',
    `Max ${savedOptions.maxDownloads}`,
  ].join(' · ');

  const foldersRowSub = !savedOptions ? optionsPending
    : [savedOptions.moviesFolder, savedOptions.tvFolder].filter(Boolean).join(' · ') || savedOptions.downloadFolder || 'Set download and library paths';

  return <section className="settings-page" ref={pageRef}>
    <div className="settings-head">
      <div>
        <h1>Settings</h1>
        <p>{computer ? `Saved on ${computer} and shared across paired devices.` : 'Saved on your computer and shared across paired devices.'}</p>
      </div>
      <span className="settings-host-pill">
        <span className={`settings-dot ${canManageFolders ? '' : 'is-warn'}`}/>
        {canManageFolders ? <>Editing on <strong>host PC</strong></> : <>Viewing from <strong>paired device</strong></>}
      </span>
    </div>

    {rootToast && screen === 'root' && <p className="settings-toast" role="status">{rootToast}</p>}

    {/* Persistent Overview Strip */}
    <section className={`settings-overview ${showAccess ? '' : 'has-3'} ${inSub ? 'is-recessed' : ''}`} aria-label="Settings overview">
      <button type="button" className={`settings-tile ${screen === 'prowlarr' ? 'is-current' : ''}`} aria-current={screen === 'prowlarr' ? 'page' : undefined} onClick={() => toggleTile('prowlarr')}>
        <span className="settings-tile-label">Release source</span>
        <strong className="settings-tile-value">{snapshot && <span className={`settings-dot ${prowlarrReady || effectiveSource === 'YTS' ? '' : 'is-warn'}`}/>}{snapshot ? effectiveSource : intPending}</strong>
        <span className="settings-tile-sub">{sourceSub}</span>
      </button>

      <button type="button" className={`settings-tile ${screen === 'tmdb' ? 'is-current' : ''}`} aria-current={screen === 'tmdb' ? 'page' : undefined} onClick={() => toggleTile('tmdb')}>
        <span className="settings-tile-label">Movie catalog</span>
        <strong className="settings-tile-value">{snapshot && <span className={`settings-dot ${tmdbReady ? '' : 'is-warn'}`}/>}{snapshot ? (tmdbReady ? 'TMDB' : 'YTS only') : intPending}</strong>
        <span className="settings-tile-sub">{snapshot ? (tmdbReady ? 'Configured' : 'Add TMDB for filters') : 'Catalog settings'}</span>
      </button>

      <button type="button" className={`settings-tile ${screen === 'folders' ? 'is-current' : ''}`} aria-current={screen === 'folders' ? 'page' : undefined} onClick={() => toggleTile('folders')}>
        <span className="settings-tile-label">Library folders</span>
        <strong className="settings-tile-value">{folderTileVal}</strong>
        <span className="settings-tile-sub">{folderTileSub}</span>
      </button>

      {showAccess && <button type="button" className={`settings-tile ${screen === 'access' ? 'is-current' : ''}`} aria-current={screen === 'access' ? 'page' : undefined} onClick={() => toggleTile('access')}>
        <span className="settings-tile-label">Household access</span>
        <strong className="settings-tile-value">{accessTileVal}</strong>
        <span className="settings-tile-sub">{canManageFolders ? 'Devices & suggestion links' : 'This browser'}</span>
      </button>}
    </section>

    {/* ROOT LIST */}
    {screen === 'root' && <>
      {intError && <p className="error-text" role="alert">{intError}{!snapshot && <button type="button" className="text-button" onClick={() => setIntRetry(n => n + 1)}>Retry</button>}</p>}
      {error && <p className="error-text" role="alert">{error}{!folders && <button type="button" className="text-button" onClick={() => setRetry(n => n + 1)}>Reload</button>}</p>}

      <div className="settings-group-label">Media sources</div>
      <div className="settings-group">
        <div className="settings-row">
          <div className="settings-row-left">
            <span className="settings-row-ico" aria-hidden="true"><SvgIco d="M16 3l4 4-4 4M20 7H4M8 21l-4-4 4-4M4 17h16"/></span>
            <div className="settings-row-text">
              <label className="settings-row-title" htmlFor="integration-provider">Release source</label>
              <span className="settings-row-sub">Automatic uses Prowlarr when reachable, otherwise YTS.</span>
            </div>
          </div>
          <select
            id="integration-provider"
            className="settings-inline-select"
            value={provider}
            disabled={intBusy || !snapshot || !canManageFolders}
            onChange={e => saveReleaseSource(e.target.value)}
          >
            <option value="auto">Automatic</option>
            <option value="prowlarr">Prowlarr</option>
            <option value="yts">YTS</option>
          </select>
        </div>

        <button type="button" className="settings-row" data-screen="prowlarr" onClick={() => onScreenChange('prowlarr')}>
          <div className="settings-row-left">
            <BrandIcon src="/prowlarr.svg" fallback="P" className="is-brand"/>
            <div className="settings-row-text">
              <span className="settings-row-title">Prowlarr</span>
              <span className="settings-row-sub">{snapshot?.prowlarrUrl || 'Search torrent indexers for movies and TV'}</span>
            </div>
          </div>
          <span className="settings-row-right">
            <StatusPill loaded={Boolean(snapshot)} configured={prowlarrReady} pending={intPending}/>
            <span className="settings-chev" aria-hidden="true">›</span>
          </span>
        </button>

        <button type="button" className="settings-row" data-screen="tmdb" onClick={() => onScreenChange('tmdb')}>
          <div className="settings-row-left">
            <BrandIcon src="/tmdb.svg" fallback="T" className="is-brand is-tmdb"/>
            <div className="settings-row-text">
              <span className="settings-row-title">TMDB catalog</span>
              <span className="settings-row-sub">Movie browsing, ratings, and genre filters</span>
            </div>
          </div>
          <span className="settings-row-right">
            <StatusPill loaded={Boolean(snapshot)} configured={tmdbReady} pending={intPending}/>
            <span className="settings-chev" aria-hidden="true">›</span>
          </span>
        </button>
      </div>

      <div className="settings-group-label">Storage &amp; downloads</div>
      <div className="settings-group">
        <button type="button" className="settings-row" data-screen="folders" onClick={() => onScreenChange('folders')}>
          <div className="settings-row-left">
            <span className="settings-row-ico" aria-hidden="true"><SvgIco d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/></span>
            <div className="settings-row-text">
              <span className="settings-row-title">Folder locations</span>
              <span className="settings-row-sub">{foldersRowSub}</span>
            </div>
          </div>
          <span className="settings-row-right"><span className="settings-chev" aria-hidden="true">›</span></span>
        </button>

        <button type="button" className="settings-row" data-screen="limits" onClick={() => onScreenChange('limits')}>
          <div className="settings-row-left">
            <span className="settings-row-ico" aria-hidden="true"><SvgIco d="M12 3v12m-5-5 5 5 5-5M4 16v5h16v-5"/></span>
            <div className="settings-row-text">
              <span className="settings-row-title">Transfer limits &amp; sharing</span>
              <span className="settings-row-sub">{limitsSub}</span>
            </div>
          </div>
          <span className="settings-row-right"><span className="settings-chev" aria-hidden="true">›</span></span>
        </button>

        <div className="settings-row">
          <div className="settings-row-left">
            <span className="settings-row-ico" aria-hidden="true"><SvgIco d="M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0M12 11v5m0-9v.2"/></span>
            <div className="settings-row-text">
              <span className="settings-row-title">Show detailed torrent info</span>
              <span className="settings-row-sub">Raw release names, staging paths, and indexer tags</span>
            </div>
          </div>
          <button
            type="button"
            role="switch"
            className="settings-switch"
            aria-checked={showAdvanced}
            aria-label="Show detailed torrent info"
            onClick={() => toggleAdvanced(!showAdvanced)}
          />
        </div>
      </div>

      <div className="settings-group-label">Appearance, household &amp; about</div>
      <div className="settings-group">
        {showAccess && <button type="button" className="settings-row" data-screen="access" onClick={() => onScreenChange('access')}>
          <div className="settings-row-left">
            <span className="settings-row-ico" aria-hidden="true"><SvgIco d="M7 2h10a2 2 0 0 1 2 2v16a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2zm5 16h.01"/></span>
            <div className="settings-row-text">
              <span className="settings-row-title">Paired devices &amp; suggestion links</span>
              <span className="settings-row-sub">{canManageFolders ? 'Manage signed-in devices and Wi-Fi suggestion links' : 'Manage this browser’s pairing and active suggestion links'}</span>
            </div>
          </div>
          <span className="settings-row-right"><span className="settings-chev" aria-hidden="true">›</span></span>
        </button>}

        <div className="settings-row">
          <div className="settings-row-left">
            <span className="settings-row-ico" aria-hidden="true"><SvgIco d="M12 3v2m0 14v2M4.93 4.93l1.41 1.41m11.32 11.32 1.41 1.41M3 12h2m14 0h2M4.93 19.07l1.41-1.41m11.32-11.32 1.41-1.41M16 12a4 4 0 1 1-8 0 4 4 0 0 1 8 0"/></span>
            <div className="settings-row-text">
              <span className="settings-row-title">Theme</span>
              <span className="settings-row-sub">Choose light, dark, or match your device</span>
            </div>
          </div>
          <div className="settings-segmented" role="group" aria-label="Theme">
            {[['light', 'Light'], ['dark', 'Dark'], ['system', 'System']].map(([mode, label]) => (
              <button
                key={mode}
                type="button"
                aria-pressed={themeMode === mode}
                onClick={() => onThemeModeChange?.(mode)}
              >{label}</button>
            ))}
          </div>
        </div>

        <button type="button" className="settings-row" data-screen="credits" onClick={() => onScreenChange('credits')}>
          <div className="settings-row-left">
            <span className="settings-row-ico" aria-hidden="true">✦</span>
            <div className="settings-row-text">
              <span className="settings-row-title">Credits</span>
              <span className="settings-row-sub">TMDB &amp; TVmaze catalog attribution</span>
            </div>
          </div>
          <span className="settings-row-right"><span className="settings-chev" aria-hidden="true">›</span></span>
        </button>
      </div>
    </>}

    {/* SUB-SCREEN BACK BAR */}
    {inSub && <div className="settings-sub-bar">
      <button type="button" className="settings-back" onClick={() => onScreenChange('root')}>← All settings</button>
    </div>}

    {/* PROWLARR SUB-SCREEN */}
    {screen === 'prowlarr' && <ProwlarrSettingsPanel
      snapshot={snapshot}
      canManage={canManageFolders}
      busy={intBusy}
      error={intError}
      message={intMessage}
      onRetry={() => { setIntError(''); setIntRetry(n => n + 1); }}
      url={url}
      setUrl={setUrl}
      apiKey={prowlarrKey}
      setApiKey={setProwlarrKey}
      ids={ids}
      setIds={setIds}
      hosts={hosts}
      setHosts={setHosts}
      indexers={indexers}
      onSave={() => saveOrTestIntegration('prowlarr')}
      onTest={() => saveOrTestIntegration('prowlarr', true)}
    />}

    {/* TMDB SUB-SCREEN */}
    {screen === 'tmdb' && <TmdbSettingsPanel
      snapshot={snapshot}
      canManage={canManageFolders}
      busy={intBusy}
      error={intError}
      message={intMessage}
      onRetry={() => { setIntError(''); setIntRetry(n => n + 1); }}
      token={tmdbToken}
      setToken={setTmdbToken}
      onSave={() => saveOrTestIntegration('tmdb')}
      onTest={() => saveOrTestIntegration('tmdb', true)}
    />}

    {/* FOLDERS SUB-SCREEN */}
    {screen === 'folders' && <section className="settings-card" aria-label="Folder locations">
      <div className="settings-card-head">
        <div>
          <h2>Folder locations</h2>
          <p>Downloads start in the download folder. Completed movies and TV shows move to their selected folders, if set.</p>
        </div>
      </div>

      {error && <p className="error-text" role="alert">{error}{!folders && <button type="button" className="text-button" onClick={() => setRetry(r => r + 1)}>Reload</button>}</p>}
      {!folders ? <p className="settings-status is-muted" role="status">{error ? 'Could not load options.' : 'Loading options…'}</p> : <form onSubmit={e => saveOptions(e, 'folders')} noValidate style={{ display: 'flex', flexDirection: 'column', gap: 16 }}>
        {!canManageFolders && <p className="notice">Folder locations are read-only here. Change them in Settings on the computer running Couch Cue.</p>}

        {canManageFolders && <>
          <div className="settings-lib-banner">
            <div>
              <strong>Import from Jellyfin or Plex</strong>
              <span>Detect local movie and TV library folders automatically.</span>
            </div>
            <button type="button" className="secondary" disabled={locked} onClick={findLibraries}>{finding ? 'Finding libraries…' : 'Find Jellyfin / Plex folders'}</button>
          </div>

          {libraries && <section className="settings-lib-list" aria-label="Import media library folders">
            <p className="settings-status is-muted" role="status">{libraries.items.length ? 'Choose a folder below, then Save folders to keep it.' : libraries.servers.length ? 'Local server data found, but no accessible TV or movie folders were found.' : 'No local Jellyfin or Plex library data found in the supported locations.'}</p>
            {libraries.items.map((item, index) => <div className="settings-lib-item" key={index}>
              <div>
                <strong>{item.source} · {item.name} · {item.kind === 'tvFolder' ? 'TV' : 'Movies'}</strong>
                <p>{item.path}</p>
              </div>
              <button type="button" className="secondary" disabled={locked} onClick={() => { edit(item.kind, item.path); setMessage('Folder selected. Save folders to keep it.'); }}>Use for {item.kind === 'tvFolder' ? 'TV' : 'Movies'}</button>
            </div>)}
            {libraries.warnings.map((warning, index) => <p key={index} className="error-text">{warning}</p>)}
          </section>}
        </>}

        <div className="settings-field">
          <div className="settings-field-head">
            <label htmlFor="downloadFolder">Download folder</label>
            <span className="settings-field-hint">Required</span>
          </div>
          <input id="downloadFolder" required value={folders.downloadFolder} readOnly={!canManageFolders} disabled={locked} onChange={e => edit('downloadFolder', e.target.value)} placeholder="Absolute PC folder path"/>
        </div>

        <div className="settings-grid-2">
          <div className="settings-field">
            <label htmlFor="moviesFolder">Movies folder</label>
            <input id="moviesFolder" value={folders.moviesFolder} readOnly={!canManageFolders} disabled={locked} onChange={e => edit('moviesFolder', e.target.value)} placeholder="Absolute PC folder path"/>
          </div>
          <div className="settings-field">
            <label htmlFor="tvFolder">TV Show folder</label>
            <input id="tvFolder" value={folders.tvFolder} readOnly={!canManageFolders} disabled={locked} onChange={e => edit('tvFolder', e.target.value)} placeholder="Absolute PC folder path"/>
          </div>
        </div>

        <small style={{ color: 'var(--muted)', fontSize: 12 }}>Folder changes apply to new downloads only; existing downloads keep their destination, including any folder chosen with Move download.</small>

        {canManageFolders && <div className="settings-actions">
          <button className="primary" disabled={locked}>{saving ? 'Saving…' : 'Save folders'}</button>
        </div>}
      </form>}
      {message && <p className="settings-status" role="status">{message}</p>}
    </section>}

    {/* LIMITS & SHARING SUB-SCREEN */}
    {screen === 'limits' && <section className="settings-card" aria-label="Transfer limits and sharing">
      <div className="settings-card-head">
        <div>
          <h2>Transfer limits &amp; sharing</h2>
          <p>Control transfer speeds, simultaneous downloads, and seeding behavior.</p>
        </div>
      </div>

      {error && <p className="error-text" role="alert">{error}{!folders && <button type="button" className="text-button" onClick={() => setRetry(r => r + 1)}>Reload</button>}</p>}
      {!folders ? <p className="settings-status is-muted" role="status">{error ? 'Could not load options.' : 'Loading options…'}</p> : <form onSubmit={e => saveOptions(e, 'limits')} noValidate style={{ display: 'flex', flexDirection: 'column', gap: 16 }}>
        <div className="settings-grid-2">
          <div className="settings-field">
            <label htmlFor="downloadLimitKiB">Download speed limit (KiB/s)</label>
            <input id="downloadLimitKiB" type="number" required min={0} max={2097151} step="1" value={folders.downloadLimitKiB} disabled={locked} onChange={e => edit('downloadLimitKiB', e.target.value)}/>
            <small>0 means unlimited. 1 KiB/s = 1,024 bytes per second.</small>
          </div>
          <div className="settings-field">
            <label htmlFor="uploadLimitKiB">Upload speed limit (KiB/s)</label>
            <input id="uploadLimitKiB" type="number" required min={0} max={2097151} step="1" value={folders.uploadLimitKiB} disabled={locked} onChange={e => edit('uploadLimitKiB', e.target.value)}/>
            <small>0 means unlimited. 1 KiB/s = 1,024 bytes per second.</small>
          </div>
        </div>

        <div className="settings-field">
          <div className="settings-field-head">
            <label htmlFor="maxDownloads">Simultaneous downloads</label>
            <span className="settings-field-hint">1–100</span>
          </div>
          <input id="maxDownloads" type="number" required min={1} max={100} step="1" value={folders.maxDownloads} disabled={locked} onChange={e => edit('maxDownloads', e.target.value)} style={{ maxWidth: 160 }}/>
        </div>

        <div className="settings-grid-2">
          <div className="settings-field">
            <label htmlFor="seedingMode">After downloading</label>
            <select id="seedingMode" value={folders.seedingMode} disabled={locked} onChange={e => edit('seedingMode', e.target.value)}>
              <option value="ratio">Share until target ratio</option>
              <option value="unlimited">Keep sharing</option>
              <option value="stop">Stop sharing</option>
            </select>
            <small>Sharing uploads downloaded files to other people.</small>
          </div>
          {folders.seedingMode === 'ratio' && <div className="settings-field">
            <label htmlFor="seedRatio">Target share ratio</label>
            <input id="seedRatio" type="number" required min="0" max="1000" step="any" value={folders.seedRatio} disabled={locked} onChange={e => edit('seedRatio', e.target.value)}/>
            <small>A ratio of 1 means you have uploaded as much as you downloaded. Downloads pause at the target. Choose Resume to keep sharing beyond it.</small>
          </div>}
        </div>

        <div className="settings-actions">
          <button className="primary" disabled={locked}>{saving ? 'Saving…' : 'Save limits'}</button>
        </div>
      </form>}
      {message && <p className="settings-status" role="status">{message}</p>}
    </section>}

    {/* ACCESS SUB-SCREEN */}
    {screen === 'access' && <>
      {deviceStatus?.devicePairingAvailable && <PairedDevices api={api} status={deviceStatus} onForget={onForget} onDisconnect={onDisconnect} onCountChange={setDeviceCount}/>}
      {deviceStatus?.guestInvitesAvailable === true && <GuestInvites api={api} onOpenInbox={onOpenInbox} onCountChange={setGuestCount}/>}
    </>}

    {/* CREDITS SUB-SCREEN */}
    {screen === 'credits' && <section className="settings-card settings-credits" aria-label="Credits">
      <div className="settings-card-head">
        <div>
          <h2>Credits</h2>
          <p>Catalog data providers powering Discover and Inbox.</p>
        </div>
      </div>
      <p>Movie data from <a href="https://www.themoviedb.org" target="_blank" rel="noreferrer"><TMDBLogo/></a>.</p>
      <p>This product uses the TMDB API but is not endorsed or certified by TMDB.</p>
      <p>TV data from <a href="https://www.tvmaze.com" target="_blank" rel="noreferrer">TVmaze</a>, licensed under <a href="https://creativecommons.org/licenses/by-sa/4.0/" target="_blank" rel="noreferrer">CC BY-SA 4.0</a>.</p>
    </section>}
  </section>;
}

export function MoveTorrent({ api, torrent, Dialog, onClose, onMoved }) {
  const [folders, setFolders] = useState(null);
  const [moveEnabled, setMoveEnabled] = useState(false);
  const [folder, setFolder] = useState('moviesFolder');
  const [custom, setCustom] = useState('');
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
    {!folders ? <p role="status">{error ? 'Could not load folders.' : 'Loading folders…'}</p> : moveEnabled && <form onSubmit={move}><label htmlFor="move-destination">Destination on the PC</label><select id="move-destination" value={folder} disabled={busy} onChange={e => setFolder(e.target.value)}><option value="moviesFolder" disabled={!folders.moviesFolder}>Movies{!folders.moviesFolder ? ' — set in Settings' : ''}</option><option value="tvFolder" disabled={!folders.tvFolder}>TV Show{!folders.tvFolder ? ' — set in Settings' : ''}</option><option value="custom">Another folder…</option></select>{folder === 'custom' ? <div className="folder-path"><input aria-label="Destination folder path" value={custom} disabled={busy} onChange={e => setCustom(e.target.value)} placeholder="Absolute PC folder path"/></div> : <p className="folder-current">{folders[folder]}</p>}<button className="primary full" disabled={busy || !(folder === 'custom' ? custom.trim() : folders[folder])}>{busy ? 'Requesting…' : torrent.is_finished ? 'Move download' : 'Move when finished'}</button></form>}
  </Dialog>;
}
