using System;
using System.Collections.Generic;
using System.Drawing;
using System.IO;
using System.Net;
using System.Text;
using System.Threading;
using System.Web.Script.Serialization;
using System.Windows.Forms;

internal sealed partial class TrayApp
{
    private string desktopLink;
    private readonly Dictionary<string, TextBox> folderInputs = new Dictionary<string, TextBox>();
    private readonly Dictionary<string, NumericUpDown> numberInputs = new Dictionary<string, NumericUpDown>();
    private ComboBox seedingMode;
    private Label settingsMessage;
    private Button saveSettings;
    private bool settingsLoaded;
    private readonly Dictionary<string, TextBox> integrationInputs = new Dictionary<string, TextBox>();
    private readonly Dictionary<string, ComboBox> secretActions = new Dictionary<string, ComboBox>();
    private readonly HashSet<string> integrationControlled = new HashSet<string>();
    private Label integrationMessage;
    private Button integrationSave, integrationTestProwlarr, integrationTestTmdb;
    private ComboBox releaseProvider;
    private bool integrationLoaded, integrationBusy;


    private void CreateSettings(TabPage page)
    {
        page.Padding = new Padding(18);
        var layout = new TableLayoutPanel { Dock = DockStyle.Top, AutoSize = true, ColumnCount = 1 };
        page.Controls.Add(layout);
        layout.Controls.Add(new Label { Text = "Download settings", Font = new Font("Segoe UI", 16, FontStyle.Bold), AutoSize = true });
        layout.Controls.Add(new Label { Text = "Folder changes apply to new downloads. Existing downloads keep their destination.\nPhones can view folder locations but cannot change them.", AutoSize = true, MaximumSize = new Size(510, 0), Margin = new Padding(3, 8, 3, 12) });
        string[] keys = { "downloadFolder", "moviesFolder", "tvFolder" };
        string[] labels = { "Download folder", "Movies folder (optional)", "TV Show folder (optional)" };
        for (int i = 0; i < keys.Length; i++) {
            string key = keys[i];
            layout.Controls.Add(new Label { Text = labels[i], AutoSize = true });
            var row = new FlowLayoutPanel { AutoSize = true, WrapContents = false };
            var input = new TextBox { Width = 365, AccessibleName = labels[i] };
            var browse = new Button { Text = "Browse...", AutoSize = true };
            browse.Click += delegate {
                using (var picker = new FolderBrowserDialog { Description = "Choose a folder on this computer", SelectedPath = input.Text, ShowNewFolderButton = true })
                    if (picker.ShowDialog(window) == DialogResult.OK) input.Text = picker.SelectedPath;
            };
            folderInputs[key] = input;
            row.Controls.Add(input); row.Controls.Add(browse); layout.Controls.Add(row);
        }
        var importLibraries = new Button { Text = "Find Jellyfin / Plex folders", AutoSize = true };
        importLibraries.Click += delegate { if (settingsLoaded) FindMediaLibraries(); };
        layout.Controls.Add(importLibraries);
        AddNumber(layout, "downloadLimitKiB", "Download speed limit (KiB/s; 0 = unlimited)", 0, 2097151, 0);
        AddNumber(layout, "uploadLimitKiB", "Upload speed limit (KiB/s; 0 = unlimited)", 0, 2097151, 0);
        AddNumber(layout, "maxDownloads", "Simultaneous downloads", 1, 100, 0);
        layout.Controls.Add(new Label { Text = "After downloading", AutoSize = true });
        seedingMode = new ComboBox { DropDownStyle = ComboBoxStyle.DropDownList, Width = 300, AccessibleName = "After downloading" };
        seedingMode.Items.AddRange(new object[] { "Share until target ratio", "Keep sharing", "Stop sharing" });
        seedingMode.SelectedIndex = 0;
        layout.Controls.Add(seedingMode);
        AddNumber(layout, "seedRatio", "Target share ratio (1 = upload as much as downloaded)", 0.001m, 1000, 3);
        seedingMode.SelectedIndexChanged += delegate { numberInputs["seedRatio"].Enabled = seedingMode.SelectedIndex == 0; };
        var actions = new FlowLayoutPanel { AutoSize = true };
        saveSettings = new Button { Text = "Save settings", AutoSize = true, Enabled = false };
        saveSettings.Click += delegate { SaveSettings(); };
        var reload = new Button { Text = "Reload", AutoSize = true };
        reload.Click += delegate { LoadSettings(); };
        actions.Controls.Add(saveSettings); actions.Controls.Add(reload); layout.Controls.Add(actions);
        settingsMessage = new Label { Text = "Waiting for Couch Cue to start...", AutoSize = true, MaximumSize = new Size(510, 0) };
        layout.Controls.Add(settingsMessage);
        CreateIntegrations(layout);
    }

    private void AddNumber(TableLayoutPanel layout, string key, string label, decimal min, decimal max, int decimals)
    {
        layout.Controls.Add(new Label { Text = label, AutoSize = true });
        var input = new NumericUpDown { Minimum = min, Maximum = max, DecimalPlaces = decimals, Increment = decimals > 0 ? 0.1m : 1, Width = 150, AccessibleName = label };
        numberInputs[key] = input;
        layout.Controls.Add(input);
    }

    private Dictionary<string, object> SettingsRequest(Dictionary<string, object> values, string endpoint = "/api/options", string pairingCode = null)
    {
        var json = new JavaScriptSerializer();
        var request = (HttpWebRequest)WebRequest.Create(desktopLink + endpoint);
        request.Proxy = null;
        request.Timeout = endpoint == "/api/integrations/test" ? 45000 : 5000;
        request.ReadWriteTimeout = endpoint == "/api/integrations/test" ? 45000 : 5000;
        request.Headers["X-Pairing-Code"] = pairingCode ?? code.Text;
        if (values != null) {
            request.Method = "POST";
            request.ContentType = "application/json";
            byte[] body = Encoding.UTF8.GetBytes(json.Serialize(values));
            request.ContentLength = body.Length;
            using (var stream = request.GetRequestStream()) stream.Write(body, 0, body.Length);
        }
        try {
            using (var response = request.GetResponse())
            using (var reader = new StreamReader(response.GetResponseStream()))
                return json.Deserialize<Dictionary<string, object>>(reader.ReadToEnd());
        } catch (WebException error) {
            if (error.Response != null) {
                using (var response = error.Response)
                using (var reader = new StreamReader(response.GetResponseStream())) {
                    var detail = json.Deserialize<Dictionary<string, object>>(reader.ReadToEnd());
                    if (detail.ContainsKey("error")) throw new Exception(Convert.ToString(detail["error"]));
                }
            }
            throw;
        }
    }

    private void FindMediaLibraries()
    {
        try {
            var result = SettingsRequest(null, "/api/media-libraries");
            var items = new JavaScriptSerializer().ConvertToType<object[]>(result["items"]);
            var warnings = new JavaScriptSerializer().ConvertToType<object[]>(result["warnings"]);
            if (items.Length == 0) {
                settingsMessage.Text = "No accessible TV/movie libraries found in supported local locations.";
                if (warnings.Length > 0) settingsMessage.Text += " " + String.Join(" ", Array.ConvertAll(warnings, x => Convert.ToString(x)));
                return;
            }
            using (var dialog = new Form { Text = "Import Jellyfin / Plex folders", Width = 650, Height = 330, StartPosition = FormStartPosition.CenterParent, AutoScroll = true }) {
                var layout = new TableLayoutPanel { Dock = DockStyle.Top, AutoSize = true, ColumnCount = 1, Padding = new Padding(12) };
                dialog.Controls.Add(layout);
                layout.Controls.Add(new Label { Text = "Choose destinations, then Save settings in the main window.", AutoSize = true });
                var choices = new Dictionary<string, ComboBox>();
                var paths = new Dictionary<string, List<string>>();
                foreach (string kind in new[] { "moviesFolder", "tvFolder" }) {
                    layout.Controls.Add(new Label { Text = kind == "tvFolder" ? "TV folder" : "Movies folder", AutoSize = true });
                    var select = new ComboBox { DropDownStyle = ComboBoxStyle.DropDownList, Width = 590 };
                    select.Items.Add("Keep current folder");
                    paths[kind] = new List<string> { "" };
                    foreach (object raw in items) {
                        var item = (Dictionary<string, object>)raw;
                        if (Convert.ToString(item["kind"]) != kind) continue;
                        string path = Convert.ToString(item["path"]);
                        select.Items.Add(item["source"] + " / " + item["name"] + " - " + path);
                        paths[kind].Add(path);
                    }
                    select.SelectedIndex = 0;
                    choices[kind] = select;
                    layout.Controls.Add(select);
                }
                if (warnings.Length > 0) layout.Controls.Add(new Label { Text = String.Join(" ", Array.ConvertAll(warnings, x => Convert.ToString(x))), AutoSize = true, MaximumSize = new Size(590, 0) });
                var use = new Button { Text = "Use selected folders", AutoSize = true, DialogResult = DialogResult.OK };
                layout.Controls.Add(use);
                dialog.AcceptButton = use;
                if (dialog.ShowDialog(window) == DialogResult.OK) {
                    foreach (var choice in choices)
                        if (choice.Value.SelectedIndex > 0) folderInputs[choice.Key].Text = paths[choice.Key][choice.Value.SelectedIndex];
                    settingsMessage.Text = "Folder choices applied. Save settings to keep them.";
                }
            }
        } catch (Exception error) { settingsMessage.Text = "Could not find libraries: " + error.Message; }
    }

    private void DisplaySettings(Dictionary<string, object> values)
    {
        foreach (var field in folderInputs) field.Value.Text = Convert.ToString(values[field.Key]);
        foreach (var field in numberInputs) field.Value.Value = Convert.ToDecimal(values[field.Key]);
        string mode = Convert.ToString(values["seedingMode"]);
        seedingMode.SelectedIndex = mode == "unlimited" ? 1 : mode == "stop" ? 2 : 0;
        numberInputs["seedRatio"].Enabled = seedingMode.SelectedIndex == 0;
        settingsLoaded = true;
        saveSettings.Enabled = true;
    }

    private void LoadSettings()
    {
        if (!ready || desktopLink == null) return;
        if (!integrationLoaded && !integrationBusy) LoadIntegrations();
        try {
            DisplaySettings(SettingsRequest(null));
            settingsMessage.Text = "Settings are shared with all paired devices.";
        } catch (Exception error) { settingsMessage.Text = "Could not load settings: " + error.Message; }
    }

    private void SaveSettings()
    {
        if (!settingsLoaded) return;
        saveSettings.Enabled = false;
        try {
            var values = new Dictionary<string, object>();
            foreach (var field in folderInputs) values[field.Key] = field.Value.Text.Trim();
            foreach (var field in numberInputs) values[field.Key] = field.Value.Value;
            values["seedingMode"] = seedingMode.SelectedIndex == 1 ? "unlimited" : seedingMode.SelectedIndex == 2 ? "stop" : "ratio";
            // The API requires JSON integers for these settings.
            foreach (string key in new[] { "downloadLimitKiB", "uploadLimitKiB", "maxDownloads" }) values[key] = Decimal.ToInt32(numberInputs[key].Value);
            DisplaySettings(SettingsRequest(values));
            settingsMessage.Text = "Settings saved. Folder changes apply to new downloads.";
        } catch (Exception error) { settingsMessage.Text = "Could not save settings: " + error.Message; }
        finally { saveSettings.Enabled = true; }
    }
    private void CreateIntegrations(TableLayoutPanel layout)
    {
        layout.Controls.Add(new Label { Text = "Connections", Font = new Font("Segoe UI", 16, FontStyle.Bold), AutoSize = true, Margin = new Padding(3, 18, 3, 6) });
        layout.Controls.Add(new Label { Text = "Configure Prowlarr and TMDB on this PC. Testing saves the connection settings first.", AutoSize = true, MaximumSize = new Size(510, 0) });
        layout.Controls.Add(new Label { Text = "Release source", AutoSize = true });
        releaseProvider = new ComboBox { DropDownStyle = ComboBoxStyle.DropDownList, Width = 300, AccessibleName = "Release source", Enabled = false };
        releaseProvider.Items.AddRange(new object[] { "Automatic", "YTS", "Prowlarr" });
        releaseProvider.SelectedIndex = 0;
        layout.Controls.Add(releaseProvider);
        layout.Controls.Add(new Label { Text = "Automatic uses configured Prowlarr while reachable, otherwise YTS. YTS provides movies only; TV needs Prowlarr or a manual magnet. Choose Save connections to apply.", AutoSize = true, MaximumSize = new Size(510, 0) });
        AddIntegrationText(layout, "prowlarrUrl", "Prowlarr URL", false);
        AddIntegrationSecret(layout, "prowlarrApiKey", "Prowlarr API key");
        AddIntegrationText(layout, "prowlarrIndexerIds", "Indexer IDs (optional, comma-separated; blank means all)", false);
        AddIntegrationText(layout, "prowlarrRedirectHosts", "Allowed private redirect hosts (advanced, comma-separated)", false);
        AddIntegrationSecret(layout, "tmdbReadAccessToken", "TMDB API key or Read Access Token");
        var buttons = new FlowLayoutPanel { AutoSize = true, WrapContents = true, MaximumSize = new Size(510, 0) };
        integrationSave = new Button { Text = "Save connections", AutoSize = true, Enabled = false };
        integrationTestProwlarr = new Button { Text = "Test Prowlarr", AutoSize = true, Enabled = false };
        integrationTestTmdb = new Button { Text = "Test TMDB", AutoSize = true, Enabled = false };
        var reload = new Button { Text = "Reload connections", AutoSize = true };
        integrationSave.Click += delegate { SaveIntegrations(null); };
        integrationTestProwlarr.Click += delegate { SaveIntegrations("prowlarr"); };
        integrationTestTmdb.Click += delegate { SaveIntegrations("tmdb"); };
        reload.Click += delegate { if (!integrationBusy) LoadIntegrations(); };
        buttons.Controls.Add(integrationSave); buttons.Controls.Add(integrationTestProwlarr); buttons.Controls.Add(integrationTestTmdb); buttons.Controls.Add(reload);
        layout.Controls.Add(buttons);
        integrationMessage = new Label { Text = "Waiting for Couch Cue to start...", AutoSize = true, MaximumSize = new Size(510, 0) };
        layout.Controls.Add(integrationMessage);
    }

    private void AddIntegrationText(TableLayoutPanel layout, string key, string label, bool secret)
    {
        layout.Controls.Add(new Label { Text = label, AutoSize = true, MaximumSize = new Size(510, 0) });
        var input = new TextBox { Width = 440, AccessibleName = label, UseSystemPasswordChar = secret, Enabled = false };
        integrationInputs[key] = input;
        layout.Controls.Add(input);
    }

    private void AddIntegrationSecret(TableLayoutPanel layout, string key, string label)
    {
        layout.Controls.Add(new Label { Text = label + " (stored credentials are never displayed)", AutoSize = true });
        var action = new ComboBox { DropDownStyle = ComboBoxStyle.DropDownList, Width = 180, Enabled = false, AccessibleName = label + " action" };
        action.Items.AddRange(new object[] { "Keep current", "Replace", "Clear" });
        action.SelectedIndex = 0;
        secretActions[key] = action;
        layout.Controls.Add(action);
        var input = new TextBox { Width = 440, AccessibleName = "New " + label, UseSystemPasswordChar = true, Enabled = false };
        integrationInputs[key] = input;
        action.SelectedIndexChanged += delegate { input.Text = ""; input.Enabled = integrationLoaded && !integrationBusy && !integrationControlled.Contains(key) && action.SelectedIndex == 1; };
        layout.Controls.Add(input);
    }

    private void IntegrationEnabled(bool enabled)
    {
        integrationBusy = !enabled;
        integrationSave.Enabled = enabled && integrationLoaded;
        integrationTestProwlarr.Enabled = enabled && integrationLoaded;
        integrationTestTmdb.Enabled = enabled && integrationLoaded;
        releaseProvider.Enabled = enabled && integrationLoaded;
        foreach (var field in integrationInputs)
            field.Value.Enabled = enabled && integrationLoaded && !integrationControlled.Contains(field.Key) && (!secretActions.ContainsKey(field.Key) || secretActions[field.Key].SelectedIndex == 1);
        foreach (var field in secretActions) field.Value.Enabled = enabled && integrationLoaded && !integrationControlled.Contains(field.Key);
    }

    private void DisplayIntegrations(Dictionary<string, object> data)
    {
        integrationControlled.Clear();
        var json = new JavaScriptSerializer();
        string provider = data.ContainsKey("releaseProvider") ? Convert.ToString(data["releaseProvider"]) : "auto";
        releaseProvider.SelectedIndex = provider == "yts" ? 1 : provider == "prowlarr" ? 2 : 0;
        foreach (object raw in json.ConvertToType<object[]>(data["environmentControlled"])) integrationControlled.Add(Convert.ToString(raw));
        integrationInputs["prowlarrUrl"].Text = Convert.ToString(data["prowlarrUrl"]);
        foreach (string key in new[] { "prowlarrIndexerIds", "prowlarrRedirectHosts" }) {
            var items = json.ConvertToType<object[]>(data[key]);
            integrationInputs[key].Text = String.Join(", ", Array.ConvertAll(items, x => Convert.ToString(x)));
        }
        foreach (var action in secretActions) { action.Value.SelectedIndex = 0; integrationInputs[action.Key].Text = ""; }
        integrationLoaded = true;
        var controlled = integrationControlled.Count > 0 ? " Environment-controlled: " + String.Join(", ", new List<string>(integrationControlled).ToArray()) + "." : "";
        integrationMessage.Text = "Prowlarr: " + (Convert.ToBoolean(data["prowlarrConfigured"]) ? "configured" : "setup needed") + "; TMDB: " + (Convert.ToBoolean(data["tmdbConfigured"]) ? "configured" : "setup needed") + "." + controlled;
        if (data.ContainsKey("effectiveReleaseProvider")) integrationMessage.Text += " Current release source: " + (Convert.ToString(data["effectiveReleaseProvider"]) == "prowlarr" ? "Prowlarr" : "YTS") + ".";
    }

    private void IntegrationAsync(Func<Dictionary<string, object>> work, Action<Dictionary<string, object>> completed)
    {
        IntegrationEnabled(false);
        ThreadPool.QueueUserWorkItem(delegate {
            Dictionary<string, object> result = null;
            string error = null;
            try { result = work(); } catch (Exception ex) { error = ex.Message; }
            if (window.IsDisposed || !window.IsHandleCreated) return;
            try { window.BeginInvoke((Action)delegate {
                if (window.IsDisposed) return;
                try { if (error != null) integrationMessage.Text = "Connection settings: " + error; else completed(result); }
                finally { IntegrationEnabled(true); }
            }); } catch (InvalidOperationException) { }
        });
    }

    private void LoadIntegrations()
    {
        if (!ready || desktopLink == null || integrationBusy) return;
        string pairing = code.Text;
        integrationMessage.Text = "Loading connection settings...";
        IntegrationAsync(() => SettingsRequest(null, "/api/integrations", pairing), DisplayIntegrations);
    }

    private void SaveIntegrations(string provider)
    {
        if (!integrationLoaded || integrationBusy) return;
        var values = new Dictionary<string, object>();
        try {
            values["releaseProvider"] = releaseProvider.SelectedIndex == 1 ? "yts" : releaseProvider.SelectedIndex == 2 ? "prowlarr" : "auto";
            if (!integrationControlled.Contains("prowlarrUrl")) values["prowlarrUrl"] = integrationInputs["prowlarrUrl"].Text.Trim();
            var ids = new List<int>();
            string rawIds = integrationInputs["prowlarrIndexerIds"].Text.Trim();
            if (rawIds.Length > 0) foreach (string part in rawIds.Split(',')) {
                int id;
                if (!Int32.TryParse(part.Trim(), out id) || id <= 0 || ids.Count >= 100) throw new Exception("Enter valid positive indexer IDs separated by commas.");
                ids.Add(id);
            }
            values["prowlarrIndexerIds"] = ids;
            var hosts = new List<string>();
            string rawHosts = integrationInputs["prowlarrRedirectHosts"].Text.Trim();
            if (rawHosts.Length > 0) foreach (string part in rawHosts.Split(',')) hosts.Add(part.Trim());
            values["prowlarrRedirectHosts"] = hosts;
            foreach (var field in secretActions) {
                if (integrationControlled.Contains(field.Key)) continue;
                string action = field.Value.SelectedIndex == 1 ? "replace" : field.Value.SelectedIndex == 2 ? "clear" : "keep";
                var secret = new Dictionary<string, object> { { "action", action } };
                if (action == "replace") secret["value"] = integrationInputs[field.Key].Text;
                values[field.Key] = secret;
            }
        } catch (Exception ex) { integrationMessage.Text = ex.Message; return; }
        string pairing = code.Text;
        integrationMessage.Text = provider == null ? "Saving connections..." : "Saving, then testing saved connection...";
        IntegrationAsync(() => {
            var saved = SettingsRequest(values, "/api/integrations", pairing);
            if (provider == null) return saved;
            try {
                var test = SettingsRequest(new Dictionary<string, object> { { "provider", provider } }, "/api/integrations/test", pairing);
                saved["_testResult"] = test;
            } catch (Exception ex) { saved["_testError"] = ex.Message; }
            return saved;
        }, result => {
            DisplayIntegrations(result);
            if (result.ContainsKey("_testError")) { integrationMessage.Text += " Saved, but test failed: " + Convert.ToString(result["_testError"]); return; }
            if (provider == null) { integrationMessage.Text += " Connections saved."; return; }
            var test = (Dictionary<string, object>)result["_testResult"];
            integrationMessage.Text += provider == "tmdb" ? " TMDB test succeeded." : " Prowlarr test succeeded (version " + Convert.ToString(test["version"]) + ").";
            if (provider == "prowlarr") {
                var json = new JavaScriptSerializer();
                var indexers = json.ConvertToType<object[]>(test["indexers"]);
                var names = new List<string>();
                foreach (object raw in indexers) { var i = (Dictionary<string, object>)raw; names.Add(Convert.ToString(i["name"]) + " (" + Convert.ToString(i["id"]) + ")"); }
                if (names.Count > 0) integrationMessage.Text += " Available indexers: " + String.Join(", ", names.ToArray()) + ".";
                if (test.ContainsKey("warnings")) integrationMessage.Text += " " + String.Join(" ", Array.ConvertAll(json.ConvertToType<object[]>(test["warnings"]), x => Convert.ToString(x)));
            }
        });
    }

}
