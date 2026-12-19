// Compile with the Windows .NET Framework compiler (see tunnel_service.py).
// SCM owns the lifetime. Task Scheduler supplies a limited interactive token
// for Docker Desktop and Credential Manager, without storing a Windows password.
using System;
using System.Diagnostics;
using System.IO;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Security.Principal;
using System.ServiceProcess;
using System.Threading;

sealed class TunnelService : ServiceBase
{
    const string Name = "ObsidianMcpTunnel";
    const string TaskName = Name + "Worker";
    const string Description = "Runs the OpenAI tunnel with the signed-in user's Docker MCP Toolkit.";
    static readonly string DirectoryPath = Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), Name);
    static readonly string Binary = Path.Combine(DirectoryPath, Name + ".exe");
    readonly object sync = new object();
    Timer timer;

    TunnelService()
    {
        ServiceName = Name;
        CanShutdown = true;
        CanHandleSessionChangeEvent = true;
    }

    static dynamic Scheduler()
    {
        dynamic scheduler = Activator.CreateInstance(Type.GetTypeFromProgID("Schedule.Service"));
        scheduler.Connect();
        return scheduler;
    }

    // No user-supplied executable or configuration is loaded by the service.
    // A stopped worker is normal before sign-in, after logout and on schema reload.
    void Check(object unused)
    {
        lock (sync)
        {
            if (timer == null) return;
            try
            {
                dynamic task = Scheduler().GetFolder(@"\").GetTask(TaskName);
                if (task.State == 3) task.Run(null); // TASK_STATE_READY
            }
            catch (COMException) { } // Retry when the session/scheduler becomes available.
            catch (UnauthorizedAccessException) { }
        }
    }

    protected override void OnStart(string[] args)
    {
        lock (sync) timer = new Timer(Check, null, 0, 15000);
    }

    protected override void OnSessionChange(SessionChangeDescription change)
    {
        if (change.Reason == SessionChangeReason.SessionLogon)
            lock (sync) if (timer != null) timer.Change(2000, 15000);
    }

    protected override void OnStop()
    {
        lock (sync)
        {
            if (timer == null) return;
            timer.Dispose();
            timer = null;
            dynamic task = Scheduler().GetFolder(@"\").GetTask(TaskName);
            if (task.State == 4 || task.State == 2) task.Stop(0);
        }
    }

    protected override void OnShutdown() { OnStop(); }

    static void Sc(string arguments)
    {
        var command = new ProcessStartInfo(Path.Combine(Environment.SystemDirectory, "sc.exe"), arguments);
        command.UseShellExecute = false;
        command.CreateNoWindow = true;
        using (var process = Process.Start(command))
        {
            process.WaitForExit();
            if (process.ExitCode != 0) throw new InvalidOperationException("Service configuration failed.");
        }
    }

    static void RegisterWorker(string python, string script)
    {
        string user = WindowsIdentity.GetCurrent().User.Value;
        string service = new NTAccount(@"NT SERVICE\" + Name).Translate(typeof(SecurityIdentifier)).Value;
        dynamic scheduler = Scheduler();
        dynamic task = scheduler.NewTask(0);
        task.RegistrationInfo.Description = Description;
        task.Principal.UserId = user;
        task.Principal.LogonType = 3; // TASK_LOGON_INTERACTIVE_TOKEN
        task.Principal.RunLevel = 0;
        task.Settings.ExecutionTimeLimit = "PT0S";
        task.Settings.DisallowStartIfOnBatteries = false;
        task.Settings.StopIfGoingOnBatteries = false;
        task.Settings.MultipleInstances = 2; // IgnoreNew
        dynamic action = task.Actions.Create(0);
        action.Path = python;
        action.Arguments = "-I -B \"" + script + "\" worker";
        action.WorkingDirectory = Path.GetDirectoryName(script);
        // Only this service SID needs execution access, not all LocalService processes.
        string acl = "D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;GRGX;;;" + service + ")(A;;GRGX;;;" + user + ")";
        scheduler.GetFolder(@"\").RegisterTaskDefinition(TaskName, task, 2 | 16, user, null, 3, acl);
    }

    static void Install(string python, string script)
    {
        if (Directory.Exists(DirectoryPath) || !File.Exists(python) || !File.Exists(script))
            throw new InvalidOperationException("Check the installation paths.");
        Directory.CreateDirectory(DirectoryPath);
        bool created = false, registered = false;
        try
        {
            File.Copy(Assembly.GetExecutingAssembly().Location, Binary);
            Sc("create " + Name + " binPath= \"\\\"" + Binary + "\\\"\" start= auto " +
               @"obj= ""NT AUTHORITY\LocalService"" depend= Schedule");
            created = true;
            Sc("sidtype " + Name + " unrestricted");
            Sc("description " + Name + " \"" + Description + "\"");
            Sc("failure " + Name + " reset= 86400 actions= restart/15000/restart/60000/restart/120000");
            RegisterWorker(python, script);
            registered = true;
            using (var control = new ServiceController(Name))
            {
                control.Start();
                control.WaitForStatus(ServiceControllerStatus.Running, TimeSpan.FromSeconds(20));
            }
        }
        catch
        {
            if (registered) Scheduler().GetFolder(@"\").DeleteTask(TaskName, 0);
            if (created) Sc("delete " + Name);
            File.Delete(Binary);
            Directory.Delete(DirectoryPath);
            throw;
        }
    }

    static void Remove()
    {
        using (var control = new ServiceController(Name))
        {
            if (control.Status != ServiceControllerStatus.Stopped)
            {
                control.Stop();
                control.WaitForStatus(ServiceControllerStatus.Stopped, TimeSpan.FromSeconds(25));
            }
        }
        dynamic folder = Scheduler().GetFolder(@"\");
        folder.DeleteTask(TaskName, 0);
        Sc("delete " + Name);
        File.Delete(Binary);
        Directory.Delete(DirectoryPath);
    }

    static int Main(string[] args)
    {
        if (args.Length == 0)
        {
            Run(new TunnelService());
            return 0;
        }
        try
        {
            if (args.Length == 3 && args[0] == "install") Install(args[1], args[2]);
            else if (args.Length == 1 && args[0] == "remove") Remove();
            else return 2;
            return 0;
        }
        catch (Exception error)
        {
            // Return a diagnostic code without persisting paths, commands or credentials.
            return Marshal.GetHRForException(error);
        }
    }
}
