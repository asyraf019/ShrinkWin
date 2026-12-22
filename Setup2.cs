using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.IO.Compression;
using System.Reflection;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using System.Threading;
using System.Windows.Forms;
using Microsoft.Win32;

namespace ShrinkWinSetup
{
    /// <summary>
    /// Installs ShrinkWin plus the Explorer context-menu layers:
    ///  1. Legacy verbs (HKCU) for folders and media files - the "Show more options" list.
    ///  2. A sparse package that gives the IExplorerCommand DLL package identity, which is
    ///     what Windows 11 requires before a command appears in the top-level menu.
    /// Everything is per-user; no elevation.
    /// </summary>
    static class Program
    {
        static string InstallDir = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "ShrinkWin");
        static string ExeName = "shrinkwin.exe";
        static string PackageName = "ShrinkWin.Shell";

        [STAThread]
        static int Main(string[] args)
        {
            bool uninstall = false, silent = false;
            foreach (var a in args)
            {
                if (a == "--uninstall") uninstall = true;
                if (a == "--silent") silent = true;
            }
            if (uninstall) return DoUninstall(silent);

            var log = new StringBuilder();
            try
            {
                foreach (var p in Process.GetProcessesByName("shrinkwin"))
                {
                    try { p.Kill(); p.WaitForExit(3000); } catch { }
                }

                Directory.CreateDirectory(InstallDir);
                string payload = Path.Combine(Path.GetTempPath(), "shrinkwin_payload_" + Guid.NewGuid().ToString("N") + ".zip");
                using (var s = Assembly.GetExecutingAssembly().GetManifestResourceStream("payload.zip"))
                using (var f = File.Create(payload))
                    s.CopyTo(f);

                string staging = Path.Combine(Path.GetTempPath(), "shrinkwin_stage_" + Guid.NewGuid().ToString("N"));
                ZipFile.ExtractToDirectory(payload, staging);
                CopyTree(staging, InstallDir);
                try { Directory.Delete(staging, true); } catch { }
                try { File.Delete(payload); } catch { }

                string exe = Path.Combine(InstallDir, ExeName);
                CreateShortcut(exe);
                RegisterUninstall();
                try
                {
                    string me = Assembly.GetExecutingAssembly().Location;
                    string dest = Path.Combine(InstallDir, "ShrinkWinSetup.exe");
                    if (!string.Equals(me, dest, StringComparison.OrdinalIgnoreCase)) File.Copy(me, dest, true);
                }
                catch { }

                // The app registers its own legacy verbs on launch; ask it to do that now so the
                // right-click entry exists even before the user opens the window.
                TryQuietLaunch(exe);
                log.AppendLine("app installed");

                bool topLevel = InstallContextMenuPackage(log);

                if (!silent)
                {
                    string note = "ShrinkWin is installed.\n\n" +
                        (topLevel
                            ? "Right-click a photo, video or folder and choose \"Compress with ShrinkWin\".\nIt is in the main Windows 11 menu.\n\n"
                            : "Right-click a photo, video or folder, then \"Show more options\" > \"Compress with ShrinkWin\".\n\n" +
                              "The top-level Windows 11 entry could not be installed automatically.\nYou can add it later from Settings inside the app.\n\n") +
                        "Pick a preset and where to save, press Compress. Originals are never changed.";
                    MessageBox.Show(note, "ShrinkWin", MessageBoxButtons.OK, MessageBoxIcon.Information);
                }
                return 0;
            }
            catch (Exception ex)
            {
                File.WriteAllText(Path.Combine(Path.GetTempPath(), "shrinkwin-install.log"), log + "\n" + ex.ToString());
                if (!silent) MessageBox.Show("Install failed: " + ex.Message, "ShrinkWin", MessageBoxButtons.OK, MessageBoxIcon.Error);
                return 1;
            }
        }

        static void TryQuietLaunch(string exe)
        {
            try
            {
                var psi = new ProcessStartInfo(exe, "--register-verbs") { UseShellExecute = false, CreateNoWindow = true };
                using (var p = Process.Start(psi)) p.WaitForExit(15000);
            }
            catch { }
        }

        /// <summary>
        /// Registers the sparse package that carries the IExplorerCommand handler. Uses
        /// external-location registration, which works without a trusted signing root.
        /// </summary>
        static bool InstallContextMenuPackage(StringBuilder log)
        {
            try
            {
                string shellDir = Path.Combine(InstallDir, "shell");
                string dll = Path.Combine(shellDir, "ShrinkWin.Shell.dll");
                string manifest = Path.Combine(shellDir, "AppxManifest.xml");
                if (!File.Exists(dll) || !File.Exists(manifest))
                {
                    log.AppendLine("context menu payload missing");
                    return false;
                }

                // The manifest's Executable must exist. Stage the app exe next to the DLL.
                string staged = Path.Combine(shellDir, "ShrinkWin.exe");
                if (!File.Exists(staged)) File.Copy(Path.Combine(InstallDir, ExeName), staged, true);

                // Publisher must match a cert the machine trusts. Registering with
                // -ExternalLocation does not require a signature, so no cert handling here.
                RunPowerShell("Get-AppxPackage -Name '" + PackageName + "' | Remove-AppxPackage -ErrorAction SilentlyContinue", log);
                string cmd = "Add-AppxPackage -Register '" + manifest + "' -ExternalLocation '" + shellDir + "' -ErrorAction Stop";
                int rc = RunPowerShell(cmd, log);
                if (rc != 0)
                {
                    log.AppendLine("package register rc=" + rc);
                    return false;
                }

                // Explorer caches context-menu handlers; bounce it so the new one is picked up.
                RunPowerShell("Get-Process explorer -ErrorAction SilentlyContinue | Stop-Process -Force", log);
                Thread.Sleep(2000);
                try { Process.Start("explorer.exe"); } catch { }
                Thread.Sleep(1500);

                var pkg = RunPowerShellCapture("(Get-AppxPackage -Name '" + PackageName + "').Status");
                log.AppendLine("package status: " + pkg);
                return pkg != null && pkg.Trim().Equals("Ok", StringComparison.OrdinalIgnoreCase);
            }
            catch (Exception ex)
            {
                log.AppendLine("package install failed: " + ex.Message);
                return false;
            }
        }

        static int RunPowerShell(string command, StringBuilder log)
        {
            try
            {
                var psi = new ProcessStartInfo("powershell.exe",
                    "-NoProfile -ExecutionPolicy Bypass -NonInteractive -Command \"" + command.Replace("\"", "\\\"") + "\"")
                {
                    UseShellExecute = false,
                    CreateNoWindow = true,
                    RedirectStandardError = true,
                    RedirectStandardOutput = true
                };
                using (var p = Process.Start(psi))
                {
                    string err = p.StandardError.ReadToEnd();
                    string outp = p.StandardOutput.ReadToEnd();
                    if (!p.WaitForExit(60000))
                    {
                        try { p.Kill(); } catch { }
                        if (log != null) log.AppendLine("powershell timeout: " + command);
                        return -1;
                    }
                    if (log != null && (err.Length > 0 || outp.Length > 0)) log.AppendLine(err + outp);
                    return p.ExitCode;
                }
            }
            catch (Exception ex)
            {
                if (log != null) log.AppendLine("powershell error: " + ex.Message);
                return -1;
            }
        }

        static string RunPowerShellCapture(string command)
        {
            try
            {
                var psi = new ProcessStartInfo("powershell.exe",
                    "-NoProfile -ExecutionPolicy Bypass -NonInteractive -Command \"" + command + "\"")
                {
                    UseShellExecute = false,
                    CreateNoWindow = true,
                    RedirectStandardOutput = true
                };
                using (var p = Process.Start(psi))
                {
                    string o = p.StandardOutput.ReadToEnd();
                    p.WaitForExit(30000);
                    return o;
                }
            }
            catch { return null; }
        }

        static void CopyTree(string from, string to)
        {
            Directory.CreateDirectory(to);
            foreach (var f in Directory.GetFiles(from, "*", SearchOption.AllDirectories))
            {
                string rel = f.Substring(from.Length).TrimStart('\\');
                string dst = Path.Combine(to, rel);
                Directory.CreateDirectory(Path.GetDirectoryName(dst));
                File.Copy(f, dst, true);
            }
        }

        static void CreateShortcut(string exe)
        {
            try
            {
                string shortcuts = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Programs), "ShrinkWin.lnk");
                Type shell = Type.GetTypeFromProgID("WScript.Shell");
                object ws = Activator.CreateInstance(shell);
                object lnk = shell.InvokeMember("CreateShortcut", BindingFlags.InvokeMethod, null, ws, new object[] { shortcuts });
                Type lt = lnk.GetType();
                lt.InvokeMember("TargetPath", BindingFlags.SetProperty, null, lnk, new object[] { exe });
                lt.InvokeMember("WorkingDirectory", BindingFlags.SetProperty, null, lnk, new object[] { InstallDir });
                lt.InvokeMember("IconLocation", BindingFlags.SetProperty, null, lnk, new object[] { exe + ",0" });
                lt.InvokeMember("Description", BindingFlags.SetProperty, null, lnk, new object[] { "Compress photos and videos" });
                lt.InvokeMember("Save", BindingFlags.InvokeMethod, null, lnk, null);
            }
            catch { }
        }

        static void RegisterUninstall()
        {
            string setup = Path.Combine(InstallDir, "ShrinkWinSetup.exe");
            using (var k = Registry.CurrentUser.CreateSubKey(@"Software\Microsoft\Windows\CurrentVersion\Uninstall\ShrinkWin"))
            {
                k.SetValue("DisplayName", "ShrinkWin");
                k.SetValue("DisplayVersion", "2.0");
                k.SetValue("Publisher", "Asyraf");
                k.SetValue("InstallLocation", InstallDir);
                k.SetValue("DisplayIcon", "\"" + Path.Combine(InstallDir, ExeName) + "\",0");
                k.SetValue("UninstallString", "\"" + setup + "\" --uninstall");
                k.SetValue("NoModify", 1, RegistryValueKind.DWord);
                k.SetValue("NoRepair", 1, RegistryValueKind.DWord);
                k.SetValue("EstimatedSize", 12000, RegistryValueKind.DWord);
            }
            // Mirror the install path so the shell extension can find the app.
            using (var k = Registry.CurrentUser.CreateSubKey(@"Software\ShrinkWin"))
                k.SetValue("ExePath", Path.Combine(InstallDir, ExeName));
        }

        static int DoUninstall(bool silent)
        {
            try
            {
                foreach (var p in Process.GetProcessesByName("shrinkwin"))
                {
                    try { p.Kill(); p.WaitForExit(3000); } catch { }
                }

                var log = new StringBuilder();
                RunPowerShell("Get-AppxPackage -Name '" + PackageName + "' | Remove-AppxPackage -ErrorAction SilentlyContinue", log);

                try { Registry.CurrentUser.DeleteSubKeyTree(@"Software\Classes\Directory\shell\ShrinkWin", false); } catch { }
                foreach (var ext in new[] { ".jpg", ".jpeg", ".png", ".heic", ".heif", ".mp4", ".mov", ".m4v" })
                {
                    try { Registry.CurrentUser.DeleteSubKeyTree(@"Software\Classes\SystemFileAssociations\" + ext + @"\shell\ShrinkWin", false); } catch { }
                }
                try { Registry.CurrentUser.DeleteSubKeyTree(@"Software\ShrinkWin", false); } catch { }
                try { Registry.CurrentUser.DeleteSubKeyTree(@"Software\Microsoft\Windows\CurrentVersion\Uninstall\ShrinkWin", false); } catch { }
                try
                {
                    string lnk = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Programs), "ShrinkWin.lnk");
                    if (File.Exists(lnk)) File.Delete(lnk);
                }
                catch { }

                RunPowerShell("Get-Process explorer -ErrorAction SilentlyContinue | Stop-Process -Force", log);
                Thread.Sleep(1500);
                try { Process.Start("explorer.exe"); } catch { }

                string me = Assembly.GetExecutingAssembly().Location;
                foreach (var f in Directory.GetFiles(InstallDir, "*", SearchOption.AllDirectories))
                {
                    if (string.Equals(f, me, StringComparison.OrdinalIgnoreCase)) continue;
                    try { File.Delete(f); } catch { }
                }
                foreach (var d in Directory.GetDirectories(InstallDir))
                {
                    try { Directory.Delete(d, true); } catch { }
                }
                string self = Path.Combine(Path.GetTempPath(), "shrinkwin_selfdelete_" + Guid.NewGuid().ToString("N") + ".cmd");
                File.WriteAllText(self, "@echo off\r\ntimeout /t 2 /nobreak >nul\r\ndel /f /q \"" + me + "\"\r\nrmdir /s /q \"" + InstallDir + "\"\r\n");
                Process.Start(new ProcessStartInfo("cmd.exe", "/c \"" + self + "\"") { WindowStyle = ProcessWindowStyle.Hidden, CreateNoWindow = true, UseShellExecute = false });

                if (!silent) MessageBox.Show("ShrinkWin removed, including the context-menu entry.", "ShrinkWin", MessageBoxButtons.OK, MessageBoxIcon.Information);
                return 0;
            }
            catch (Exception ex)
            {
                if (!silent) MessageBox.Show("Uninstall problem: " + ex.Message, "ShrinkWin");
                return 1;
            }
        }
    }
}
