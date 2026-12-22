// ShrinkWin Explorer context menu handler (IExplorerCommand).
// Built with MSVC into ShrinkWin.Shell.dll and activated by dllhost.exe through the
// sparse-package manifest. Menu methods must stay fast: GetState is the only filter.

#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <shlobj.h>
#include <shlwapi.h>
#include <shobjidl.h>
#include <string>
#include <vector>

static const CLSID CLSID_ShrinkCommand =
    {0x9F2B7A11, 0x4C6D, 0x4E2A, {0x9C, 0x51, 0x2E, 0x8B, 0x7D, 0x4A, 0x1C, 0x33}};

static const wchar_t* kTitle = L"Compress with ShrinkWin";
static const wchar_t* kTip =
    L"Shrink photos and videos on this device. Originals are never changed.";

static bool IsMediaExt(const std::wstring& ext) {
    static const wchar_t* kExts[] = {L"jpg", L"jpeg", L"png", L"heic",
                                     L"heif", L"mp4", L"mov", L"m4v"};
    std::wstring e;
    e.reserve(ext.size());
    for (wchar_t c : ext) e.push_back((wchar_t)towlower(c));
    for (auto k : kExts)
        if (e == k) return true;
    return false;
}

static std::wstring AppExe() {
    wchar_t local[MAX_PATH] = {0};
    DWORD n = GetEnvironmentVariableW(L"LOCALAPPDATA", local, MAX_PATH);
    if (n > 0 && n < MAX_PATH) {
        std::wstring p = std::wstring(local) + L"\\ShrinkWin\\shrinkwin.exe";
        if (GetFileAttributesW(p.c_str()) != INVALID_FILE_ATTRIBUTES) return p;
    }
    wchar_t buf[MAX_PATH * 2] = {0};
    DWORD sz = sizeof(buf);
    if (RegGetValueW(HKEY_CURRENT_USER, L"Software\\ShrinkWin", L"ExePath",
                     RRF_RT_REG_SZ, nullptr, buf, &sz) == ERROR_SUCCESS) {
        if (GetFileAttributesW(buf) != INVALID_FILE_ATTRIBUTES) return buf;
    }
    return std::wstring();
}

// Gather the shell selection as filesystem paths.
static std::vector<std::wstring> SelectionPaths(IShellItemArray* items) {
    std::vector<std::wstring> out;
    if (!items) return out;
    DWORD count = 0;
    if (FAILED(items->GetCount(&count))) return out;
    for (DWORD i = 0; i < count; ++i) {
        IShellItem* item = nullptr;
        if (FAILED(items->GetItemAt(i, &item)) || !item) continue;
        PWSTR path = nullptr;
        if (SUCCEEDED(item->GetDisplayName(SIGDN_FILESYSPATH, &path)) && path) {
            out.emplace_back(path);
            CoTaskMemFree(path);
        }
        item->Release();
    }
    return out;
}

static bool IsDir(const std::wstring& p) {
    DWORD a = GetFileAttributesW(p.c_str());
    return a != INVALID_FILE_ATTRIBUTES && (a & FILE_ATTRIBUTE_DIRECTORY);
}

static std::wstring ExtOf(const std::wstring& p) {
    size_t dot = p.find_last_of(L'.');
    size_t sep = p.find_last_of(L"\\/");
    if (dot == std::wstring::npos || (sep != std::wstring::npos && dot < sep)) return L"";
    return p.substr(dot + 1);
}

class ShrinkCommand final : public IExplorerCommand {
public:
    // IUnknown
    IFACEMETHODIMP QueryInterface(REFIID riid, void** ppv) override {
        if (!ppv) return E_POINTER;
        if (riid == IID_IUnknown || riid == IID_IExplorerCommand) {
            *ppv = static_cast<IExplorerCommand*>(this);
            AddRef();
            return S_OK;
        }
        *ppv = nullptr;
        return E_NOINTERFACE;
    }
    IFACEMETHODIMP_(ULONG) AddRef() override { return InterlockedIncrement(&_ref); }
    IFACEMETHODIMP_(ULONG) Release() override {
        ULONG r = InterlockedDecrement(&_ref);
        if (r == 0) delete this;
        return r;
    }

    // IExplorerCommand
    IFACEMETHODIMP GetTitle(IShellItemArray*, PWSTR* name) override {
        return SHStrDupW(kTitle, name);
    }
    IFACEMETHODIMP GetIcon(IShellItemArray*, PWSTR* icon) override {
        std::wstring exe = AppExe();
        if (exe.empty()) { *icon = nullptr; return S_FALSE; }
        std::wstring spec = exe + L",0";
        return SHStrDupW(spec.c_str(), icon);
    }
    IFACEMETHODIMP GetToolTip(IShellItemArray*, PWSTR* tip) override {
        return SHStrDupW(kTip, tip);
    }
    IFACEMETHODIMP GetCanonicalName(GUID* guid) override {
        *guid = GUID_NULL;
        return S_OK;
    }
    IFACEMETHODIMP GetState(IShellItemArray* items, BOOL okToBeSlow,
                            EXPCMDSTATE* state) override {
        (void)okToBeSlow;
        if (!state) return E_POINTER;
        auto paths = SelectionPaths(items);
        if (paths.empty()) { *state = ECS_HIDDEN; return S_OK; }
        for (auto& p : paths) {
            if (IsDir(p) || IsMediaExt(ExtOf(p))) { *state = ECS_ENABLED; return S_OK; }
        }
        *state = ECS_HIDDEN;
        return S_OK;
    }
    IFACEMETHODIMP Invoke(IShellItemArray* items, IBindCtx*) override {
        auto paths = SelectionPaths(items);
        std::wstring exe = AppExe();
        if (exe.empty()) return E_FAIL;

        std::wstring cmd = L"\"" + exe + L"\"";
        int kept = 0;
        for (auto& p : paths) {
            if (IsDir(p) || IsMediaExt(ExtOf(p))) {
                cmd += L" \"" + p + L"\"";
                ++kept;
            }
        }
        if (kept == 0) return E_FAIL;

        STARTUPINFOW si = {sizeof(si)};
        PROCESS_INFORMATION pi = {};
        std::vector<wchar_t> buf(cmd.begin(), cmd.end());
        buf.push_back(0);
        if (!CreateProcessW(exe.c_str(), buf.data(), nullptr, nullptr, FALSE,
                            CREATE_UNICODE_ENVIRONMENT, nullptr, nullptr, &si, &pi)) {
            return HRESULT_FROM_WIN32(GetLastError());
        }
        CloseHandle(pi.hProcess);
        CloseHandle(pi.hThread);
        return S_OK;
    }
    IFACEMETHODIMP GetFlags(EXPCMDFLAGS* flags) override {
        if (!flags) return E_POINTER;
        *flags = ECF_DEFAULT;
        return S_OK;
    }
    IFACEMETHODIMP EnumSubCommands(IEnumExplorerCommand** cmds) override {
        if (cmds) *cmds = nullptr;
        return E_NOTIMPL;
    }

private:
    LONG _ref = 1;
};

// ---- COM class factory ----

class Factory final : public IClassFactory {
public:
    IFACEMETHODIMP QueryInterface(REFIID riid, void** ppv) override {
        if (!ppv) return E_POINTER;
        if (riid == IID_IUnknown || riid == IID_IClassFactory) {
            *ppv = static_cast<IClassFactory*>(this);
            AddRef();
            return S_OK;
        }
        *ppv = nullptr;
        return E_NOINTERFACE;
    }
    IFACEMETHODIMP_(ULONG) AddRef() override { return InterlockedIncrement(&_ref); }
    IFACEMETHODIMP_(ULONG) Release() override {
        ULONG r = InterlockedDecrement(&_ref);
        if (r == 0) delete this;
        return r;
    }
    IFACEMETHODIMP CreateInstance(IUnknown* outer, REFIID riid, void** ppv) override {
        if (outer) return CLASS_E_NOAGGREGATION;
        auto* cmd = new (std::nothrow) ShrinkCommand();
        if (!cmd) return E_OUTOFMEMORY;
        HRESULT hr = cmd->QueryInterface(riid, ppv);
        cmd->Release();
        return hr;
    }
    IFACEMETHODIMP LockServer(BOOL lock) override {
        (void)lock;
        return S_OK;
    }

private:
    LONG _ref = 1;
};

// ---- DLL exports ----

STDAPI DllGetClassObject(REFCLSID rclsid, REFIID riid, void** ppv) {
    if (rclsid != CLSID_ShrinkCommand) return CLASS_E_CLASSNOTAVAILABLE;
    auto* f = new (std::nothrow) Factory();
    if (!f) return E_OUTOFMEMORY;
    HRESULT hr = f->QueryInterface(riid, ppv);
    f->Release();
    return hr;
}

STDAPI DllCanUnloadNow() { return S_FALSE; }

BOOL WINAPI DllMain(HINSTANCE inst, DWORD reason, LPVOID) {
    if (reason == DLL_PROCESS_ATTACH) DisableThreadLibraryCalls(inst);
    return TRUE;
}
