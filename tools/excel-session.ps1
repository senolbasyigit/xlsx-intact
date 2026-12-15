# Shared helper for excel-accept.ps1 and make-fixtures.ps1 (dot-source it).
# Development machine only: needs Windows PowerShell 5.1 and a desktop Excel.
#
# Start-ExcelSession starts a PRIVATE Excel instance and refuses to touch
# anything else:
#   * the EXCEL.EXE process ids are recorded before the COM object is created;
#     the instance we got must be a new process, otherwise nothing is touched
#     and an error is thrown (a user's running Excel is never quit or killed);
#   * a guard thread (compiled C#, so it is not blocked by the script thread
#     sitting inside a COM call) dismisses every dialog owned by that PID,
#     records its text, and kills that PID if the hard timeout passes;
#   * Stop-ExcelSession always quits, releases COM objects and, if Excel
#     lingers, kills only the process object we started.

$ErrorActionPreference = 'Stop'

if (-not ('ExcelGuard' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

public sealed class ExcelGuard
{
    private delegate bool EnumProc(IntPtr h, IntPtr l);
    [DllImport("user32.dll")] private static extern bool EnumWindows(EnumProc cb, IntPtr l);
    [DllImport("user32.dll")] private static extern bool EnumChildWindows(IntPtr p, EnumProc cb, IntPtr l);
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int GetWindowText(IntPtr h, StringBuilder sb, int n);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int GetClassName(IntPtr h, StringBuilder sb, int n);
    [DllImport("user32.dll")] private static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] private static extern bool IsWindowEnabled(IntPtr h);
    [DllImport("user32.dll")] private static extern bool PostMessage(IntPtr h, uint msg, IntPtr w, IntPtr l);

    private const uint BM_CLICK = 0x00F5;
    private const uint WM_CLOSE = 0x0010;

    // Buttons that end or close a dialog, most conservative first
    // (English and Turkish; & accelerators are stripped before comparing).
    private static readonly string[] EndButtons = new string[] {
        "Cancel", "\u0130ptal", "No", "Hay\u0131r", "Close", "Kapat",
        "End", "Son", "OK", "Tamam"
    };

    private readonly int pid;
    private readonly DateTime startTime;
    private readonly DateTime deadline;
    private readonly object lk = new object();
    private readonly List<string> dialogs = new List<string>();
    private readonly Dictionary<long, int> attempts = new Dictionary<long, int>();
    private volatile bool stopFlag;
    private volatile bool timedOut;
    private Thread thread;

    public ExcelGuard(int pid, int timeoutSec)
    {
        this.pid = pid;
        this.startTime = Process.GetProcessById(pid).StartTime;
        this.deadline = DateTime.UtcNow.AddSeconds(timeoutSec);
    }

    public static int PidOfWindow(IntPtr hwnd)
    {
        uint p = 0;
        GetWindowThreadProcessId(hwnd, out p);
        return (int)p;
    }

    public bool TimedOut { get { return timedOut; } }

    public string[] Dialogs()
    {
        lock (lk) { return dialogs.ToArray(); }
    }

    public void Start()
    {
        thread = new Thread(Run);
        thread.IsBackground = true;
        thread.Start();
    }

    public void Stop()
    {
        stopFlag = true;
        if (thread != null) { thread.Join(3000); }
    }

    private void Run()
    {
        while (!stopFlag)
        {
            Thread.Sleep(250);
            if (DateTime.UtcNow > deadline)
            {
                timedOut = true;
                KillOwn();
                return;
            }
            try { Sweep(); } catch (Exception) { }
        }
    }

    // Kill only the process we started (same pid AND same start time).
    private void KillOwn()
    {
        try
        {
            Process p = Process.GetProcessById(pid);
            if (p.ProcessName.Equals("EXCEL", StringComparison.OrdinalIgnoreCase) && p.StartTime == startTime)
            {
                p.Kill();
            }
        }
        catch (Exception) { }
    }

    private static string ClassOf(IntPtr h)
    {
        StringBuilder sb = new StringBuilder(256);
        GetClassName(h, sb, 256);
        return sb.ToString();
    }

    private static string TextOf(IntPtr h)
    {
        StringBuilder sb = new StringBuilder(2048);
        GetWindowText(h, sb, 2048);
        return sb.ToString();
    }

    private void Sweep()
    {
        List<IntPtr> found = new List<IntPtr>();
        EnumWindows(delegate (IntPtr h, IntPtr l)
        {
            uint p = 0;
            GetWindowThreadProcessId(h, out p);
            if ((int)p != pid || !IsWindowVisible(h)) { return true; }
            string cn = ClassOf(h);
            if (cn == "#32770" || cn == "NUIDialog" || cn.StartsWith("bosa_sdm", StringComparison.Ordinal))
            {
                found.Add(h);
            }
            return true;
        }, IntPtr.Zero);

        foreach (IntPtr h in found) { Dismiss(h); }
    }

    private void Dismiss(IntPtr h)
    {
        int n;
        long key = h.ToInt64();
        attempts.TryGetValue(key, out n);
        n++;
        attempts[key] = n;
        if (n > 8) { return; } // stuck dialog: stop poking, timeout will deal with it

        List<string> texts = new List<string>();
        List<KeyValuePair<string, IntPtr>> buttons = new List<KeyValuePair<string, IntPtr>>();
        EnumChildWindows(h, delegate (IntPtr c, IntPtr l)
        {
            string t = TextOf(c);
            if (ClassOf(c) == "Button")
            {
                if (IsWindowEnabled(c)) { buttons.Add(new KeyValuePair<string, IntPtr>(t.Replace("&", ""), c)); }
            }
            else if (t.Length > 0) { texts.Add(t); }
            return true;
        }, IntPtr.Zero);

        if (n == 1)
        {
            string desc = "[" + ClassOf(h) + "] \"" + TextOf(h) + "\"";
            if (texts.Count > 0) { desc += " " + string.Join(" | ", texts.ToArray()); }
            lock (lk) { dialogs.Add(desc); } // each handle is recorded once
        }

        if (n <= 2)
        {
            foreach (string want in EndButtons)
            {
                foreach (KeyValuePair<string, IntPtr> b in buttons)
                {
                    if (string.Equals(b.Key, want, StringComparison.OrdinalIgnoreCase))
                    {
                        PostMessage(b.Value, BM_CLICK, IntPtr.Zero, IntPtr.Zero);
                        return;
                    }
                }
            }
        }
        // No known button, or the click did not work: close the window.
        PostMessage(h, WM_CLOSE, IntPtr.Zero, IntPtr.Zero);
    }
}
'@
}

function Get-ExcelPids {
    @(Get-Process -Name EXCEL -ErrorAction SilentlyContinue | ForEach-Object { $_.Id })
}

function Start-ExcelSession {
    param([int]$TimeoutSec = 60)

    $before = Get-ExcelPids
    $excel = New-Object -ComObject Excel.Application
    $hwndPid = 0
    try { $hwndPid = [ExcelGuard]::PidOfWindow([IntPtr]$excel.Hwnd) } catch {}
    $after = Get-ExcelPids
    $fresh = @($after | Where-Object { $before -notcontains $_ })

    $ours = 0
    if ($hwndPid -ne 0 -and $fresh -contains $hwndPid) { $ours = $hwndPid }
    elseif ($hwndPid -eq 0 -and $fresh.Count -eq 1) { $ours = $fresh[0] }

    if ($ours -eq 0) {
        # Not provably ours (e.g. COM attached to a running Excel): hands off.
        # Release our reference only; no Quit, no Kill, no property changes.
        [void][Runtime.InteropServices.Marshal]::ReleaseComObject($excel)
        throw "Could not identify a new Excel process (hwnd pid=$hwndPid, new pids=[$($fresh -join ',')], pre-existing=[$($before -join ',')]). Refusing to touch Excel."
    }

    $proc = Get-Process -Id $ours
    $guard = New-Object ExcelGuard($ours, $TimeoutSec)
    $guard.Start()

    $session = [pscustomobject]@{ Excel = $excel; Pid = $ours; Process = $proc; Guard = $guard }
    try {
        $excel.Visible = $false
        $excel.DisplayAlerts = $false
        $excel.AskToUpdateLinks = $false
        $excel.EnableEvents = $false
        $excel.AutomationSecurity = 3   # msoAutomationSecurityForceDisable: never run macros on open
    } catch {
        Stop-ExcelSession $session
        throw
    }
    $session
}

function Stop-ExcelSession {
    param($Session)
    if ($null -eq $Session) { return }
    try {
        if ($Session.Excel) {
            try { $Session.Excel.Quit() } catch {}
            [void][Runtime.InteropServices.Marshal]::ReleaseComObject($Session.Excel)
            $Session.Excel = $null
        }
    } catch {}
    [GC]::Collect(); [GC]::WaitForPendingFinalizers()
    try {
        if (-not $Session.Process.WaitForExit(10000)) { $Session.Process.Kill() }
    } catch {}
    $Session.Guard.Stop()
}
