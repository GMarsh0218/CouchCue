using System;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Net.NetworkInformation;
using System.Net.Sockets;
using System.Text;
using System.Threading;
using System.Windows.Forms;

// Native Windows shell; the existing Python server still handles all requests.
internal sealed partial class TrayApp : ApplicationContext
{
    private readonly Form window;
    private readonly TextBox code;
    private readonly PictureBox qrImage;
    private readonly Label phoneAddress;
    private readonly NotifyIcon tray;
    private readonly Process server;
    private readonly System.Windows.Forms.Timer timer;
    private readonly EventWaitHandle showEvent;
    private readonly StringBuilder errors = new StringBuilder();
    private bool quitting;
    private bool ready;
    private DateTime started = DateTime.UtcNow;

    [STAThread]
    private static void Main()
    {
        Application.EnableVisualStyles();
        Application.SetCompatibleTextRenderingDefault(false);
        bool first;
        using (var mutex = new Mutex(true, @"Local\CouchCue.Tray", out first))
        using (var signal = new EventWaitHandle(false, EventResetMode.AutoReset, @"Local\CouchCue.ShowCode"))
        {
            if (!first) { signal.Set(); return; }
            try { Application.Run(new TrayApp(signal)); }
            catch (Exception error) { MessageBox.Show(error.Message, "Couch Cue", MessageBoxButtons.OK, MessageBoxIcon.Error); }
        }
    }

    private TrayApp(EventWaitHandle signal)
    {
        showEvent = signal;
        string root = AppDomain.CurrentDomain.BaseDirectory;
        if (!File.Exists(Path.Combine(root, "dist", "index.html")))
            throw new Exception("Build Couch Cue first by running Build-Tray.ps1 in the app folder.");
        window = new Form {
            Text = "Couch Cue", ClientSize = new Size(580, 720),
            FormBorderStyle = FormBorderStyle.FixedDialog, MaximizeBox = false,
            MinimizeBox = false, StartPosition = FormStartPosition.CenterScreen,
            BackColor = Color.FromArgb(246, 245, 239), ShowInTaskbar = true
        };
        var tabs = new TabControl { Dock = DockStyle.Fill };
        var connectPage = new TabPage("Connect phone") { BackColor = window.BackColor };
        var settingsPage = new TabPage("Settings") { BackColor = window.BackColor, AutoScroll = true };
        tabs.TabPages.Add(connectPage);
        tabs.TabPages.Add(settingsPage);
        window.Controls.Add(tabs);
        CreateSettings(settingsPage);
        tabs.SelectedIndexChanged += delegate { if (tabs.SelectedTab == settingsPage) LoadSettings(); };
        var connectionLayout = new TableLayoutPanel {
            Dock = DockStyle.Fill, ColumnCount = 1, RowCount = 7,
            Padding = new Padding(20, 16, 20, 12), BackColor = window.BackColor
        };
        connectionLayout.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 100));
        foreach (int height in new[] { 42, 30, 344, 32, 26, 58 })
            connectionLayout.RowStyles.Add(new RowStyle(SizeType.Absolute, height));
        connectionLayout.RowStyles.Add(new RowStyle(SizeType.Percent, 100));
        connectPage.Controls.Add(connectionLayout);
        connectionLayout.Controls.Add(new Label {
            Text = "Scan with your phone to open Couch Cue", Dock = DockStyle.Fill, Margin = Padding.Empty,
            TextAlign = ContentAlignment.MiddleCenter, Font = new Font("Georgia", 18),
            ForeColor = Color.FromArgb(32, 59, 45)
        }, 0, 0);
        var qrCard = new Panel {
            Size = new Size(344, 344), Anchor = AnchorStyles.None,
            Margin = Padding.Empty, BackColor = Color.White
        };
        qrCard.Paint += delegate(object sender, PaintEventArgs e) {
            using (var border = new Pen(Color.FromArgb(218, 224, 210)))
                e.Graphics.DrawRectangle(border, 0, 0, qrCard.Width - 1, qrCard.Height - 1);
        };
        qrImage = new PictureBox {
            Location = new Point(12, 12), Size = new Size(320, 320),
            BackColor = Color.White, SizeMode = PictureBoxSizeMode.CenterImage,
            AccessibleName = "Scan to open Couch Cue on your phone"
        };
        qrCard.Controls.Add(qrImage);
        connectionLayout.Controls.Add(qrCard, 0, 2);
        phoneAddress = new Label {
            Text = "Starting...", Dock = DockStyle.Fill, Margin = Padding.Empty,
            TextAlign = ContentAlignment.MiddleCenter, Font = new Font("Segoe UI", 9),
            ForeColor = Color.FromArgb(112, 121, 105),
            AccessibleName = "Phone link"
        };
        connectionLayout.Controls.Add(phoneAddress, 0, 3);
        connectionLayout.Controls.Add(new Label {
            Text = "YOUR CONNECT CODE", Dock = DockStyle.Fill, Margin = Padding.Empty,
            TextAlign = ContentAlignment.BottomCenter, Font = new Font("Segoe UI", 8, FontStyle.Bold),
            ForeColor = Color.FromArgb(112, 121, 105)
        }, 0, 4);
        code = new TextBox {
            Text = "Starting...", ReadOnly = true, BorderStyle = BorderStyle.None,
            Dock = DockStyle.Fill, Margin = new Padding(0, 4, 0, 0),
            Font = new Font("Segoe UI", 28, FontStyle.Bold), TextAlign = HorizontalAlignment.Center,
            BackColor = window.BackColor, ForeColor = Color.FromArgb(32, 59, 45),
            AccessibleName = "Connect code"
        };
        connectionLayout.Controls.Add(code, 0, 5);
        connectionLayout.Controls.Add(new Label {
            Text = "Keep your phone and PC on the same Wi-Fi.", Dock = DockStyle.Fill,
            Margin = Padding.Empty, TextAlign = ContentAlignment.MiddleCenter,
            Font = new Font("Segoe UI", 9), ForeColor = Color.FromArgb(112, 121, 105)
        }, 0, 6);
        window.FormClosing += delegate(object sender, FormClosingEventArgs e) {
            if (!quitting && e.CloseReason == CloseReason.UserClosing) { e.Cancel = true; window.Hide(); }
        };
        var menu = new ContextMenuStrip();
        menu.Items.Add("Show connect code", null, delegate { ShowCode(); });
        menu.Items.Add("Settings", null, delegate { window.Show(); window.Activate(); tabs.SelectedTab = settingsPage; LoadSettings(); });
        menu.Items.Add(new ToolStripSeparator());
        menu.Items.Add("Quit Couch Cue", null, delegate { ExitThread(); });
        tray = new NotifyIcon { Text = "Couch Cue", Icon = CreateIcon(), ContextMenuStrip = menu, Visible = true };
        window.Icon = tray.Icon;
        tray.MouseClick += delegate(object sender, MouseEventArgs e) { if (e.Button == MouseButtons.Left) ShowCode(); };
        // Create the UI handle before output callbacks arrive, even while hidden.
        IntPtr handle = window.Handle;
        string python = Environment.GetEnvironmentVariable("COUCH_PYTHON");
        if (String.IsNullOrEmpty(python)) {
            python = Path.Combine(root, @".venv\Scripts\python.exe");
            if (!File.Exists(python))
                throw new Exception("Set up the Couch Cue Python runtime first: run Build-Tray.ps1 or node scripts/setup-python.cjs.");
        }
        server = new Process { StartInfo = new ProcessStartInfo {
            FileName = python, Arguments = "-u scripts/tray_server.py", WorkingDirectory = root,
            UseShellExecute = false, CreateNoWindow = true,
            RedirectStandardOutput = true, RedirectStandardError = true, RedirectStandardInput = true
        }};
        string phoneHost = FindPhoneHost();
        if (phoneHost != null) server.StartInfo.EnvironmentVariables["COUCH_PHONE_HOST"] = phoneHost;
        server.OutputDataReceived += delegate(object sender, DataReceivedEventArgs e) {
            if (e.Data == null) return;
            if (e.Data.StartsWith("Desktop link: ", StringComparison.Ordinal)) {
                string link = e.Data.Substring(14);
                window.BeginInvoke((Action)delegate { desktopLink = link; if (tabs.SelectedTab == settingsPage) LoadSettings(); });
            } else if (e.Data.StartsWith("Phone link: ", StringComparison.Ordinal)) {
                string link = e.Data.Substring(12);
                window.BeginInvoke((Action)delegate { phoneAddress.Text = link; qrImage.AccessibleDescription = link; });
            } else if (e.Data.StartsWith("Phone QR: ", StringComparison.Ordinal)) {
                string bits = e.Data.Substring(10);
                window.BeginInvoke((Action)delegate {
                    var previous = qrImage.Image;
                    qrImage.Image = RenderQr(bits, qrImage.ClientSize.Width);
                    if (previous != null) previous.Dispose();
                });
            } else if (e.Data.StartsWith("Phone unavailable: ", StringComparison.Ordinal)) {
                window.BeginInvoke((Action)delegate { phoneAddress.Text = "Connect PC to Wi-Fi, then restart."; });
            }
            const string prefix = "Pairing code: ";
            if (e.Data != null && e.Data.StartsWith(prefix, StringComparison.Ordinal)) {
                string value = e.Data.Substring(prefix.Length).Trim();
                window.BeginInvoke((Action)delegate {
                    ready = true;
                    code.Text = value;
                    code.Font = new Font("Segoe UI", value.Length > 12 ? 14 : 28, FontStyle.Bold);
                    tray.Text = "Couch Cue - running";
                    if (tabs.SelectedTab == settingsPage) LoadSettings();
                });
            }
        };
        server.ErrorDataReceived += delegate(object sender, DataReceivedEventArgs e) {
            if (e.Data != null) lock (errors) {
                if (errors.Length > 6000) errors.Remove(0, 3000);
                errors.AppendLine(e.Data);
            }
        };
        timer = new System.Windows.Forms.Timer { Interval = 250 };
        timer.Tick += delegate {
            if (showEvent.WaitOne(0)) ShowCode();
            if (server.HasExited) {
                timer.Stop();
                string detail;
                lock (errors) detail = errors.ToString().Trim();
                MessageBox.Show("Couch Cue stopped. " + (detail.Length == 0 ? "Check Python and your app settings." : detail),
                    "Couch Cue", MessageBoxButtons.OK, MessageBoxIcon.Error);
                ExitThread();
            } else if (!ready && (DateTime.UtcNow - started).TotalSeconds > 30) {
                timer.Stop();
                MessageBox.Show("Couch Cue could not finish starting. Check Python and your app settings.", "Couch Cue");
                ExitThread();
            }
        };
        try {
            server.Start();
            server.BeginOutputReadLine();
            server.BeginErrorReadLine();
            timer.Start();
        } catch {
            tray.Visible = false;
            tray.Dispose();
            window.Dispose();
            server.Dispose();
            throw;
        }
    }

    private void ShowCode() { window.Show(); window.Activate(); code.SelectAll(); }

    protected override void ExitThreadCore()
    {
        quitting = true;
        timer.Stop();
        timer.Dispose();
        tray.Visible = false;
        tray.Icon.Dispose();
        tray.Dispose();
        if (!server.HasExited) {
            try {
                server.StandardInput.WriteLine("shutdown");
                server.StandardInput.Flush();
                server.StandardInput.Close();
            } catch (IOException) { } catch (InvalidOperationException) { }
            // Allow resume data and unfinished storage moves to settle before exit.
            if (!server.WaitForExit(30000)) {
                server.Kill();
                server.WaitForExit(5000);
            }
        }
        server.Dispose();
        if (qrImage.Image != null) qrImage.Image.Dispose();
        window.Dispose();
        base.ExitThreadCore();
    }

    private static Icon CreateIcon()
    {
        return Icon.ExtractAssociatedIcon(Application.ExecutablePath);
    }

    private static string FindPhoneHost()
    {
        // Prefer real Wi-Fi/Ethernet adapters with a gateway over virtual/VPN adapters.
        foreach (NetworkInterfaceType type in new[] { NetworkInterfaceType.Wireless80211, NetworkInterfaceType.Ethernet })
            foreach (var adapter in NetworkInterface.GetAllNetworkInterfaces()) {
                if (adapter.OperationalStatus != OperationalStatus.Up || adapter.NetworkInterfaceType != type) continue;
                var properties = adapter.GetIPProperties();
                bool gateway = false;
                foreach (var route in properties.GatewayAddresses)
                    if (route.Address.AddressFamily == AddressFamily.InterNetwork && route.Address.ToString() != "0.0.0.0") gateway = true;
                if (!gateway) continue;
                foreach (var address in properties.UnicastAddresses)
                    if (address.Address.AddressFamily == AddressFamily.InterNetwork && !address.Address.ToString().StartsWith("169.254."))
                        return address.Address.ToString();
            }
        return null;
    }

    private static Bitmap RenderQr(string bits, int availableSize)
    {
        int size = (int)Math.Sqrt(bits.Length);
        if (size * size != bits.Length || size < 21) throw new ArgumentException("Invalid QR code.");
        // Integer module sizes and a four-module quiet zone keep phone scans crisp.
        int scale = Math.Max(1, availableSize / (size + 8));
        var bitmap = new Bitmap((size + 8) * scale, (size + 8) * scale);
        using (var graphics = Graphics.FromImage(bitmap)) {
            graphics.Clear(Color.White);
            for (int y = 0; y < size; y++)
                for (int x = 0; x < size; x++)
                    if (bits[y * size + x] == '1') graphics.FillRectangle(Brushes.Black, (x + 4) * scale, (y + 4) * scale, scale, scale);
        }
        return bitmap;
    }
}
