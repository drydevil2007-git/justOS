/* What a .NET program throws, also when it catches it, and what some of its
 * methods call. The runtime loads it before the program:
 *
 *   DOTNET_STARTUP_HOOKS=Z:\home\nethook.dll
 *   NETHOOK_OUT=Z:\home\nethook.txt    where it writes
 *   NETHOOK_TYPES=A.B;C.D              types of which it lists the methods' calls
 */
using System;
using System.Collections.Generic;
using System.IO;
using System.Reflection;
using System.Reflection.Emit;

internal static class StartupHook
{
    [ThreadStatic] static bool inside;
    static readonly object sync = new object();
    static readonly Dictionary<string, int> seen = new Dictionary<string, int>();
    static readonly HashSet<string> wanted = new HashSet<string>();
    static OpCode[] one = new OpCode[256], two = new OpCode[256];
    static StreamWriter file;

    public static void Initialize()
    {
        // The program may start others, such as the window that says it crashed.
        file = new StreamWriter(new FileStream(Environment.GetEnvironmentVariable("NETHOOK_OUT") ?? "nethook.txt",
            FileMode.Append, FileAccess.Write, FileShare.ReadWrite)) { AutoFlush = true };
        foreach (string t in (Environment.GetEnvironmentVariable("NETHOOK_TYPES") ?? "").Split(';'))
            if (t != "") wanted.Add(t);
        AppDomain.CurrentDomain.FirstChanceException += (o, e) => Thrown(e.Exception);
        AppDomain.CurrentDomain.ProcessExit += (o, e) => List();
        file.WriteLine("nethook: here, " + Environment.Version + ", process " + Environment.ProcessId);
    }

    static void Thrown(Exception e)
    {
        if (inside) return;
        inside = true;
        try
        {
            lock (sync)
            {
                string what = e.GetType().FullName + " 0x" + e.HResult.ToString("x8") + ": " + e.Message;
                int n;
                seen.TryGetValue(what, out n);
                seen[what] = n + 1;
                if (n < 2 && seen.Count < 300)
                {
                    file.WriteLine("thrown " + DateTime.Now.ToString("HH:mm:ss.fff") + " " + what.Replace("\n", " "));
                    string[] lines = Environment.StackTrace.Split('\n');
                    int shown = 0;
                    foreach (string line in lines)
                        if (!line.Contains("StartupHook") && !line.Contains("System.Environment") && shown++ < 24)
                            file.WriteLine("  " + line.Trim());
                }
                List();
            }
        }
        catch (Exception x) { file.WriteLine("nethook: " + x.Message); }
        inside = false;
    }

    static void List()
    {
        if (wanted.Count == 0) return;
        foreach (Assembly a in AppDomain.CurrentDomain.GetAssemblies())
            foreach (string name in new List<string>(wanted))
            {
                Type t = null;
                try { t = a.GetType(name); } catch { }
                if (t == null) continue;
                wanted.Remove(name);
                try { Methods(t); } catch (Exception x) { file.WriteLine("nethook: " + x.Message); }
            }
    }

    static void Methods(Type t)
    {
        const BindingFlags all = BindingFlags.Public | BindingFlags.NonPublic | BindingFlags.Instance | BindingFlags.Static | BindingFlags.DeclaredOnly;

        foreach (FieldInfo f in typeof(OpCodes).GetFields(BindingFlags.Public | BindingFlags.Static))
        {
            OpCode c = (OpCode)f.GetValue(null);
            if (c.Size == 1) one[c.Value & 255] = c; else two[c.Value & 255] = c;
        }
        file.WriteLine("type " + t.FullName + " : " + t.BaseType);
        foreach (MethodBase m in t.GetMethods(all)) Calls(m);
        foreach (MethodBase m in t.GetConstructors(all)) Calls(m);
    }

    static void Calls(MethodBase m)
    {
        MethodBody body = null;
        try { body = m.GetMethodBody(); } catch { }
        file.WriteLine("method " + m);
        if (body == null) return;
        byte[] il = body.GetILAsByteArray();
        foreach (ExceptionHandlingClause c in body.ExceptionHandlingClauses)
            file.WriteLine("  try " + c.TryOffset.ToString("x") + "-" + (c.TryOffset + c.TryLength).ToString("x") + " " + c.Flags + " "
                + c.HandlerOffset.ToString("x") + (c.Flags == ExceptionHandlingClauseOptions.Clause ? " " + c.CatchType : ""));
        for (int i = 0; i < il.Length; )
        {
            int at = i;
            OpCode c = il[i] == 0xfe ? two[il[i + 1]] : one[il[i]];
            string text = c.Name;
            i += c.Size;
            switch (c.OperandType)
            {
                case OperandType.InlineNone: if (c.FlowControl != FlowControl.Return && c.FlowControl != FlowControl.Throw) text = null; break;
                case OperandType.ShortInlineVar: case OperandType.ShortInlineI: i += 1; text = null; break;
                case OperandType.ShortInlineBrTarget: text += " " + (i + 1 + (sbyte)il[i]).ToString("x"); i += 1; break;
                case OperandType.InlineVar: i += 2; text = null; break;
                case OperandType.InlineI8: case OperandType.InlineR: i += 8; text = null; break;
                case OperandType.InlineSwitch: i += 4 + 4 * BitConverter.ToInt32(il, i); break;
                case OperandType.InlineBrTarget: text += " " + (i + 4 + BitConverter.ToInt32(il, i)).ToString("x"); i += 4; break;
                case OperandType.InlineI: text += " " + BitConverter.ToInt32(il, i).ToString("x"); i += 4; break;
                case OperandType.InlineString:
                    try { text += " \"" + m.Module.ResolveString(BitConverter.ToInt32(il, i)) + "\""; } catch { }
                    i += 4; break;
                case OperandType.InlineMethod: case OperandType.InlineField: case OperandType.InlineType: case OperandType.InlineTok:
                    try
                    {
                        MemberInfo x = m.Module.ResolveMember(BitConverter.ToInt32(il, i),
                            m.DeclaringType.IsGenericType ? m.DeclaringType.GetGenericArguments() : null,
                            m.IsGenericMethod ? m.GetGenericArguments() : null);
                        text += " " + (x.DeclaringType != null ? x.DeclaringType.Name + "." : "") + x.Name;
                    }
                    catch { text += " ?"; }
                    i += 4; break;
                default: i += 4; text = null; break;
            }
            if (text != null) file.WriteLine("  " + at.ToString("x") + " " + text);
        }
    }
}
