"""Save the dedicated tunnel runtime key in this user's Windows Credential Manager."""
import ctypes as c
from ctypes import wintypes as w
import sys

TARGET = "ObsidianMcpTunnel/ControlPlane"
GENERIC = 1
PERSIST_LOCAL_MACHINE = 2  # Same user, subsequent logons on this computer only.
NOT_FOUND = 1168


class Credential(c.Structure):
    _fields_ = [
        ("Flags", w.DWORD), ("Type", w.DWORD), ("TargetName", w.LPWSTR),
        ("Comment", w.LPWSTR), ("LastWritten", w.FILETIME),
        ("CredentialBlobSize", w.DWORD), ("CredentialBlob", c.c_void_p),
        ("Persist", w.DWORD), ("AttributeCount", w.DWORD),
        ("Attributes", c.c_void_p), ("TargetAlias", w.LPWSTR), ("UserName", w.LPWSTR),
    ]


def valid(key):
    return (key.startswith("sk-") and not key.startswith("sk-admin-")
            and 16 <= len(key) <= 1280 and key.isascii() and key.isprintable()
            and " " not in key)


def load_key():
    api = c.WinDLL("advapi32", use_last_error=True)
    entry = c.POINTER(Credential)()
    if not api.CredReadW(TARGET, GENERIC, 0, c.byref(entry)):
        if c.get_last_error() == NOT_FOUND:
            return None
        raise c.WinError(c.get_last_error())
    try:
        data = entry.contents
        key = c.string_at(data.CredentialBlob, data.CredentialBlobSize).decode("utf-16-le")
        return key if valid(key) else None
    finally:
        api.CredFree(entry)


def save_key(key):
    if not valid(key):
        raise ValueError("A regular tunnel runtime key is required.")
    api = c.WinDLL("advapi32", use_last_error=True)
    blob = c.create_unicode_buffer(key)
    entry = Credential(Type=GENERIC, TargetName=TARGET, UserName="tunnel-client",
                       Persist=PERSIST_LOCAL_MACHINE, CredentialBlobSize=len(key) * 2,
                       CredentialBlob=c.addressof(blob))
    try:
        if not api.CredWriteW(c.byref(entry), 0):
            raise c.WinError(c.get_last_error())
    finally:
        c.memset(blob, 0, c.sizeof(blob))


def forget_key():
    api = c.WinDLL("advapi32", use_last_error=True)
    if not api.CredDeleteW(TARGET, GENERIC, 0) and c.get_last_error() != NOT_FOUND:
        raise c.WinError(c.get_last_error())


def prompt():
    import tkinter as tk
    from tkinter import ttk

    window = tk.Tk()
    window.title("Obsidian MCP • OpenAI Secure MCP Tunnel")
    window.attributes("-topmost", True)
    window.resizable(False, False)
    panel = ttk.Frame(window, padding=20)
    panel.pack()
    ttk.Label(panel, text="Enter the dedicated OpenAI tunnel runtime API key.\n"
              "Save it in Windows Credential Manager for this account on this PC.").pack(anchor="w")
    field = ttk.Entry(panel, show="*", width=64)
    field.pack(fill="x", pady=12)
    message = ttk.Label(panel, text="")
    message.pack(anchor="w")
    saved = False

    def submit(*_):
        nonlocal saved
        key = field.get().strip()
        field.delete(0, "end")
        if not valid(key):
            message.configure(text="Enter a regular sk- runtime key. Admin keys are refused.")
            return
        try:
            save_key(key)
            saved = load_key() == key
        except (OSError, ValueError):
            saved = False
        if saved:
            window.destroy()
        else:
            message.configure(text="Could not verify the saved credential. Please try again.")

    ttk.Button(panel, text="Save key", command=submit).pack(side="right")
    ttk.Button(panel, text="Cancel", command=window.destroy).pack(side="right", padx=8)
    window.bind("<Return>", submit)
    window.bind("<Escape>", lambda _: window.destroy())
    window.after(200, field.focus_force)
    window.mainloop()
    return 0 if saved else 1


if __name__ == "__main__":
    if sys.argv[1:] == ["forget"]:
        forget_key()
    elif len(sys.argv) == 1:
        sys.exit(prompt())
    else:
        sys.exit("Run without arguments to save a key, or with 'forget' to remove it.")
