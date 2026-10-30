using System;
using System.Diagnostics;
using System.IO;
using System.Windows.Forms;

// The desktop UI and tray lifecycle live in Electron; this keeps the root shortcut.
internal static class TrayLauncher
{
    [STAThread]
    private static void Main()
    {
        string root = AppDomain.CurrentDomain.BaseDirectory;
        string executable = Path.Combine(root, @"desktop-build\Couch Cue-win32-x64\Couch Cue.exe");
        try {
            if (!File.Exists(executable)) throw new Exception("Build Couch Cue first by running Build-Tray.ps1.");
            Process.Start(new ProcessStartInfo { FileName = executable, WorkingDirectory = root, UseShellExecute = false });
        } catch (Exception error) { MessageBox.Show(error.Message, "Couch Cue", MessageBoxButtons.OK, MessageBoxIcon.Error); }
    }
}
