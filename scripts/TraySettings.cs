using System;
using System.Collections.Generic;
using System.Drawing;
using System.IO;
using System.Net;
using System.Text;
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
    }

    private void AddNumber(TableLayoutPanel layout, string key, string label, decimal min, decimal max, int decimals)
    {
        layout.Controls.Add(new Label { Text = label, AutoSize = true });
        var input = new NumericUpDown { Minimum = min, Maximum = max, DecimalPlaces = decimals, Increment = decimals > 0 ? 0.1m : 1, Width = 150, AccessibleName = label };
        numberInputs[key] = input;
        layout.Controls.Add(input);
    }

    private Dictionary<string, object> SettingsRequest(Dictionary<string, object> values, string endpoint = "/api/options")
    {
        var json = new JavaScriptSerializer();
        var request = (HttpWebRequest)WebRequest.Create(desktopLink + endpoint);
        request.Proxy = null;
        request.Timeout = 5000;
        request.ReadWriteTimeout = 5000;
        request.Headers["X-Pairing-Code"] = code.Text;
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
}
