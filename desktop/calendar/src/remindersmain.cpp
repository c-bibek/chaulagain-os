// SPDX-FileCopyrightText: 2026 Reion Wong <reionwong@gmail.com>
// SPDX-License-Identifier: BSD-3-Clause

#include "calendarstore.h"
#include "reminderservice.h"

#include <base/dbus.h>
#include <base/event_loop.h>
#include <base/i18n.h>
#include <base/locale.h>
#include <base/session_language.h>


int main()
{
    danphe::base::Locale::setProcessLocale();
    danphe::i18n::setDomain("danphe-calendar");
    danphe::base::EventLoop loop;
    danphe::base::dbus::Connection* bus = danphe::base::dbus::Connection::session(&loop);
    if (!bus || !bus->requestName("org.danphe.CalendarReminders"))
        return 0;

    danphe::base::SessionLanguage language(bus);
    CalendarStore store;
    ReminderService service(&store, bus);

    // A wake from suspend checks at once rather than when the timer, which
    // stood still meanwhile, runs out.
    danphe::base::dbus::Match sleep;
    if (danphe::base::dbus::Connection* system = danphe::base::dbus::Connection::system(&loop)) {
        danphe::base::dbus::Proxy login(system, "org.freedesktop.login1", "/org/freedesktop/login1",
                                          "org.freedesktop.login1.Manager");
        sleep = login.onSignal("PrepareForSleep", [&service](const danphe::base::dbus::Message& message) {
            bool sleeping = true;
            if (message.read(sleeping) && !sleeping)
                service.check();
        });
    }
    store.loadAsync();
    return loop.run();
}
