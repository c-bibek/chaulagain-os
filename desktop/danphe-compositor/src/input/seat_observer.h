// Copyright 2017 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE.chromium file.
//
// Upstream: chromium/src/components/exo/seat_observer.h
// Revision: 7acd40ddefff49c9d36144999aafdbb674dbd07a

#ifndef DANPHE_INPUT_SEAT_OBSERVER_H_
#define DANPHE_INPUT_SEAT_OBSERVER_H_

namespace danphe::compositor {
class Surface;
}

namespace danphe::input {

class SeatObserver
{
public:
    virtual ~SeatObserver() = default;

    virtual void onSurfaceFocused(compositor::Surface* gainedFocus,
                                  compositor::Surface* lostFocus) = 0;

    // Independent of keyboard and selection focus.
    virtual void onCursorChanged() { }

    virtual void onCursorPositionChanged() { }

    // Called after the seat's xkb modifier state has been updated.
    virtual void onKeyboardModifierUpdated() {}

    // The modifier state was carried over into the new keymap.
    virtual void onKeyboardLayoutUpdated() {}

    virtual void onKeyRepeatSettingsChanged() {}

    virtual void onCapabilitiesChanged() {}
};

} // namespace danphe::input

#endif // DANPHE_INPUT_SEAT_OBSERVER_H_
