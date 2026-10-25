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
internal sealed class TrayApp : ApplicationContext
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
            Text = "Couch Cue", ClientSize = new Size(260, 354),
            FormBorderStyle = FormBorderStyle.FixedDialog, MaximizeBox = false,
            MinimizeBox = false, StartPosition = FormStartPosition.CenterScreen,
            BackColor = Color.FromArgb(246, 245, 239), ShowInTaskbar = true
        };
        qrImage = new PictureBox {
            Location = new Point(20, 8), Size = new Size(220, 220),
            BackColor = Color.White, SizeMode = PictureBoxSizeMode.CenterImage,
            AccessibleName = "Scan to open Couch Cue on your phone"
        };
        window.Controls.Add(qrImage);
        phoneAddress = new Label {
            Text = "Starting...", Location = new Point(8, 231), Size = new Size(244, 18),
            TextAlign = ContentAlignment.MiddleCenter, Font = new Font("Segoe UI", 8),
            AccessibleName = "Phone link"
        };
        window.Controls.Add(phoneAddress);
        code = new TextBox {
            Text = "Starting...", ReadOnly = true, BorderStyle = BorderStyle.None,
            Location = new Point(14, 254), Size = new Size(232, 55),
            Font = new Font("Segoe UI", 28, FontStyle.Bold), TextAlign = HorizontalAlignment.Center,
            BackColor = window.BackColor, ForeColor = Color.FromArgb(32, 59, 45),
            AccessibleName = "Connect code"
        };
        window.Controls.Add(code);
        window.Controls.Add(new Label {
            Text = "CouchCue", Dock = DockStyle.Bottom, Height = 32,
            TextAlign = ContentAlignment.MiddleCenter, Font = new Font("Segoe UI", 10),
            BackColor = Color.FromArgb(32, 59, 45), ForeColor = Color.White
        });
        window.FormClosing += delegate(object sender, FormClosingEventArgs e) {
            if (!quitting && e.CloseReason == CloseReason.UserClosing) { e.Cancel = true; window.Hide(); }
        };
        var menu = new ContextMenuStrip();
        menu.Items.Add("Show connect code", null, delegate { ShowCode(); });
        menu.Items.Add(new ToolStripSeparator());
        menu.Items.Add("Quit Couch Cue", null, delegate { ExitThread(); });
        tray = new NotifyIcon { Text = "Couch Cue", Icon = CreateIcon(), ContextMenuStrip = menu, Visible = true };
        window.Icon = tray.Icon;
        tray.MouseClick += delegate(object sender, MouseEventArgs e) { if (e.Button == MouseButtons.Left) ShowCode(); };
        // Create the UI handle before output callbacks arrive, even while hidden.
        IntPtr handle = window.Handle;
        string python = Environment.GetEnvironmentVariable("COUCH_PYTHON");
        if (String.IsNullOrEmpty(python)) {
            string bundled = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
                @".cache\codex-runtimes\codex-primary-runtime\dependencies\python\python.exe");
            python = File.Exists(bundled) ? bundled : "python.exe";
        }
        server = new Process { StartInfo = new ProcessStartInfo {
            FileName = python, Arguments = "-u scripts/tray_server.py", WorkingDirectory = root,
            UseShellExecute = false, CreateNoWindow = true,
            RedirectStandardOutput = true, RedirectStandardError = true
        }};
        string phoneHost = FindPhoneHost();
        if (phoneHost != null) server.StartInfo.EnvironmentVariables["COUCH_PHONE_HOST"] = phoneHost;
        server.OutputDataReceived += delegate(object sender, DataReceivedEventArgs e) {
            if (e.Data == null) return;
            if (e.Data.StartsWith("Phone link: ", StringComparison.Ordinal)) {
                string link = e.Data.Substring(12);
                window.BeginInvoke((Action)delegate { phoneAddress.Text = link; qrImage.AccessibleDescription = link; });
            } else if (e.Data.StartsWith("Phone QR: ", StringComparison.Ordinal)) {
                string bits = e.Data.Substring(10);
                window.BeginInvoke((Action)delegate { qrImage.Image = RenderQr(bits); });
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
        if (!server.HasExited) { server.Kill(); server.WaitForExit(5000); }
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

    private static Bitmap RenderQr(string bits)
    {
        int size = (int)Math.Sqrt(bits.Length);
        if (size * size != bits.Length || size < 21) throw new ArgumentException("Invalid QR code.");
        // Integer module sizes and a four-module quiet zone keep phone scans crisp.
        int scale = 220 / (size + 8);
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
