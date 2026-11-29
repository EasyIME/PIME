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

namespace PIME {

namespace {

// Must stay in sync with g_textServiceClsid in PIMETextService/PIMEImeModule.cpp.
// {35F67E9D-A54D-4177-9697-8B0AB71A9E04}
constexpr CLSID kPimeTextServiceClsid = {
    0x35f67e9d, 0xa54d, 0x4177, { 0x96, 0x97, 0x8b, 0x0a, 0xb7, 0x1a, 0x9e, 0x04 }
};

} // namespace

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
