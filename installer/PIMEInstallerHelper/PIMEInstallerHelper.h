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

#ifndef PIME_INSTALLER_HELPER_H
#define PIME_INSTALLER_HELPER_H

#include <Windows.h>
#include <cstddef>
#include <string>

namespace PIME {

// Pure helper exposed for unit testing REG_MULTI_SZ PendingFileRenameOperations parsing.
bool containsPendingRenamePath(const wchar_t* multiSz, size_t wcharCount, const wchar_t* targetPath);

namespace NsisPlugin {

// Standard NSIS Unicode plugin stack node layout (matches NSIS pluginapi.h).
struct NsisStackNode {
    NsisStackNode* next;
    wchar_t text[1];
};

bool popString(NsisStackNode** stacktop, std::wstring& out);
void pushString(NsisStackNode** stacktop, int stringSize, const wchar_t* text);

} // namespace NsisPlugin
} // namespace PIME

// Exported as NSIS Unicode plugin entry points so both the installer and uninstaller
// embed this self-contained DLL via !addplugindir, instead of calling exports in
// $INSTDIR\x86\PIMETextService.dll (which may be absent in older PIME releases).
extern "C" {

// Pushes "0" if only the current user is logged on, or "1" if another user session
// is active (or running under a different account / SYSTEM) so a reboot is needed.
void __cdecl NeedsRebootOnUninstall(HWND hwndParent,
                                    int string_size,
                                    wchar_t* variables,
                                    PIME::NsisPlugin::NsisStackNode** stacktop,
                                    void* extra);

// Disables registered PIME TSF profiles via InstallLayoutOrTipUserReg before
// unregistering the COM DLL, preventing InputSwitch.dll crashes during upgrades
// from older PIME versions whose DllUnregisterServer does not do this first.
void __cdecl UnregisterLangProfiles(HWND hwndParent,
                                    int string_size,
                                    wchar_t* variables,
                                    PIME::NsisPlugin::NsisStackNode** stacktop,
                                    void* extra);

// Pops a target path and pushes "1" if HKLM\...\PendingFileRenameOperations
// schedules that exact path for rename or deletion on reboot, or "0" otherwise.
void __cdecl HasPendingFileRename(HWND hwndParent,
                                  int string_size,
                                  wchar_t* variables,
                                  PIME::NsisPlugin::NsisStackNode** stacktop,
                                  void* extra);

} // extern "C"

#endif // PIME_INSTALLER_HELPER_H
