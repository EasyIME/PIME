// Copyright (C) 2026 Hong Jen Yee (PCMan) <pcman.tw@gmail.com>
//
// API design and architecture by Hong Jen Yee (PCMan).
// Implementation generated with AI assistance from Google Antigravity.
//
// This library is free software; you can redistribute it and/or
// modify it under the terms of the GNU Library General Public
// License as published by the Free Software Foundation; either
// version 2 of the License, or (at your option) any later version.
//
// This library is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the GNU
// Library General Public License for more details.
//
// You should have received a copy of the GNU Library General Public
// License along with this library; if not, write to the
// Free Software Foundation, Inc., 51 Franklin St, Fifth Floor,
// Boston, MA  02110-1301, USA.

#include "PIMEInstallerHelper.h"
#include <libIME2/src/LangProfileRegistry.h>

#include <cwchar>
#include <string>
#include <string_view>
#include <vector>

namespace PIME {

namespace {

// Must stay in sync with g_textServiceClsid in PIMETextService/PIMEImeModule.cpp.
// {35F67E9D-A54D-4177-9697-8B0AB71A9E04}
constexpr CLSID kPimeTextServiceClsid = {
    0x35f67e9d, 0xa54d, 0x4177, { 0x96, 0x97, 0x8b, 0x0a, 0xb7, 0x1a, 0x9e, 0x04 }
};

std::wstring normalizeWindowsPath(std::wstring_view path) {
    // Strip NT prefixes such as "\??\", "!\??\", or "*1\??\" by anchoring at "<drive>:\".
    size_t colonSlash = path.find(L":\\");
    if (colonSlash != std::wstring_view::npos && colonSlash >= 1) {
        path = path.substr(colonSlash - 1);
    }

    // Trim trailing backslashes while preserving root paths like "C:\".
    while (path.size() > 3 && path.back() == L'\\') {
        path.remove_suffix(1);
    }
    return std::wstring(path);
}

bool pathMatchesNormalized(const wchar_t* entry, size_t entryLen, const std::wstring& normalizedTarget) {
    if (entryLen == 0) {
        return false;
    }
    std::wstring normalizedEntry = normalizeWindowsPath(std::wstring_view(entry, entryLen));
    return ::_wcsicmp(normalizedEntry.c_str(), normalizedTarget.c_str()) == 0;
}

} // namespace

bool containsPendingRenamePath(const wchar_t* multiSz, size_t wcharCount, const wchar_t* targetPath) {
    if (!multiSz || wcharCount == 0 || !targetPath || !*targetPath) {
        return false;
    }

    std::wstring normalizedTarget = normalizeWindowsPath(targetPath);
    if (normalizedTarget.empty()) {
        return false;
    }

    size_t offset = 0;
    while (offset < wcharCount) {
        size_t srcLen = ::wcsnlen(multiSz + offset, wcharCount - offset);
        if (srcLen == 0) {
            break; // Double-NUL terminator reached (end of REG_MULTI_SZ)
        }
        if (pathMatchesNormalized(multiSz + offset, srcLen, normalizedTarget)) {
            return true;
        }
        offset += srcLen + 1;
        if (offset >= wcharCount) {
            break;
        }

        // PendingFileRenameOperations stores (src, dst) pairs; dst is an empty string ("")
        // for delete-on-reboot operations, so do NOT stop on an empty dst.
        size_t dstLen = ::wcsnlen(multiSz + offset, wcharCount - offset);
        if (dstLen > 0 && pathMatchesNormalized(multiSz + offset, dstLen, normalizedTarget)) {
            return true;
        }
        offset += dstLen + 1;
    }
    return false;
}

namespace NsisPlugin {

bool popString(NsisStackNode** stacktop, std::wstring& out) {
    if (!stacktop || !*stacktop) {
        out.clear();
        return false;
    }
    NsisStackNode* node = *stacktop;
    out.assign(node->text);
    *stacktop = node->next;
    ::GlobalFree(node);
    return true;
}

void pushString(NsisStackNode** stacktop, int stringSize, const wchar_t* text) {
    if (!stacktop || stringSize <= 0) {
        return;
    }
    const size_t allocBytes = sizeof(NsisStackNode) + static_cast<size_t>(stringSize) * sizeof(wchar_t);
    auto* node = static_cast<NsisStackNode*>(::GlobalAlloc(GPTR, allocBytes));
    if (!node) {
        return;
    }
    ::lstrcpynW(node->text, text ? text : L"", stringSize);
    node->next = *stacktop;
    *stacktop = node;
}

} // namespace NsisPlugin
} // namespace PIME

extern "C" void __cdecl NeedsRebootOnUninstall(HWND /*hwndParent*/,
                                               int string_size,
                                               wchar_t* /*variables*/,
                                               PIME::NsisPlugin::NsisStackNode** stacktop,
                                               void* /*extra*/) {
    const wchar_t* result = Ime::isOnlyCurrentUserLoggedOn() ? L"0" : L"1";
    PIME::NsisPlugin::pushString(stacktop, string_size, result);
}

extern "C" void __cdecl UnregisterLangProfiles(HWND /*hwndParent*/,
                                               int /*string_size*/,
                                               wchar_t* /*variables*/,
                                               PIME::NsisPlugin::NsisStackNode** /*stacktop*/,
                                               void* /*extra*/) {
    Ime::unregisterLangProfilesBeforeTipRemoval(PIME::kPimeTextServiceClsid);
}

extern "C" void __cdecl HasPendingFileRename(HWND /*hwndParent*/,
                                             int string_size,
                                             wchar_t* /*variables*/,
                                             PIME::NsisPlugin::NsisStackNode** stacktop,
                                             void* /*extra*/) {
    std::wstring targetPath;
    if (!PIME::NsisPlugin::popString(stacktop, targetPath) || targetPath.empty()) {
        PIME::NsisPlugin::pushString(stacktop, string_size, L"0");
        return;
    }

    HKEY sessionMgrKey = NULL;
    if (::RegOpenKeyExW(HKEY_LOCAL_MACHINE,
                        L"SYSTEM\\CurrentControlSet\\Control\\Session Manager",
                        0,
                        KEY_QUERY_VALUE,
                        &sessionMgrKey) != ERROR_SUCCESS) {
        PIME::NsisPlugin::pushString(stacktop, string_size, L"0");
        return;
    }

    DWORD type = 0;
    DWORD byteSize = 0;
    LSTATUS status = ::RegQueryValueExW(sessionMgrKey, L"PendingFileRenameOperations", nullptr, &type, nullptr, &byteSize);
    if (status != ERROR_SUCCESS || type != REG_MULTI_SZ || byteSize < sizeof(wchar_t)) {
        ::RegCloseKey(sessionMgrKey);
        PIME::NsisPlugin::pushString(stacktop, string_size, L"0");
        return;
    }

    size_t wcharCount = byteSize / sizeof(wchar_t);
    std::vector<wchar_t> buffer(wcharCount + 2, L'\0');
    status = ::RegQueryValueExW(sessionMgrKey,
                                L"PendingFileRenameOperations",
                                nullptr,
                                &type,
                                reinterpret_cast<LPBYTE>(buffer.data()),
                                &byteSize);
    ::RegCloseKey(sessionMgrKey);

    bool found = (status == ERROR_SUCCESS && type == REG_MULTI_SZ)
                 && PIME::containsPendingRenamePath(buffer.data(), byteSize / sizeof(wchar_t), targetPath.c_str());
    PIME::NsisPlugin::pushString(stacktop, string_size, found ? L"1" : L"0");
}
