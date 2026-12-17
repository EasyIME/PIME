# Copyright (C) 2026 Hong Jen Yee (PCMan) <pcman.tw@gmail.com>
#
# API design and architecture by Hong Jen Yee (PCMan).
# Implementation generated with AI assistance from Google Antigravity (Gemini 3.8 Flash).
#
# This library is free software; you can redistribute it and/or
# modify it under the terms of the GNU Lesser General Public
# License as published by the Free Software Foundation; either
# version 2.1 of the License, or (at your option) any later version.
#
# This library is distributed in the hope that it will be useful,
# but WITHOUT ANY WARRANTY; without even the implied warranty of
# MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the GNU
# Lesser General Public License for more details.
#
# You should have received a copy of the GNU Lesser General Public
# License along with this library; if not, write to the Free Software
# Foundation, Inc., 51 Franklin Street, Fifth Floor, Boston, MA  02110-1301  USA

"""Base class for CIN table state containers."""

import concurrent.futures
from typing import Optional


class CinTableBase:
    """Base class for CIN table state containers.

    Encapsulates table loading state (cin, loading) and provides
    asynchronous Future-backed synchronization, dynamic loading state,
    and non-blocking table access.
    """

    def __init__(self):
        self.future = None

    @property
    def loading(self):
        """Returns True if a background loading task is currently in progress."""
        if self.future is not None:
            return not self.future.done()
        return False

    @property
    def cin(self):
        """Returns the loaded table instance if ready, or None if still loading.

        A load that ended with an exception has no table: ``future.result()``
        re-raises there, so read it inside a try and report the absence
        instead (upstream #1057).
        """
        if self.future is not None and self.future.done():
            try:
                return self.future.result()
            except Exception:
                return None
        return None

    def wait(self, timeout: Optional[float] = None):
        """Waits for background loading to complete and returns the table object.

        Args:
            timeout: Maximum seconds to wait. None means wait indefinitely.

        Returns:
            The loaded table instance, None if no loading task was scheduled,
            or None when the load ended with an exception (upstream #1057).
        """
        if self.future is not None:
            try:
                return self.future.result(timeout=timeout)
            except concurrent.futures.TimeoutError:
                raise
            except Exception:
                return None
        return None


__all__ = ["CinTableBase"]
