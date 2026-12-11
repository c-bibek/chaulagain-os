// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

// Prints what src/networkmanager/wifi.rs declares of <linux/netlink.h>,
// <linux/genetlink.h> and <linux/nl80211.h>, and the sizes inet.rs passes
// to inet_ntop(), from the headers themselves, for the test that compares
// both.

#include <arpa/inet.h>
#include <linux/genetlink.h>
#include <linux/netlink.h>
#include <linux/nl80211.h>
#include <stdio.h>

int main(void)
{
    printf("sizeof.nlmsghdr %zu\n", sizeof(struct nlmsghdr));
    printf("const.NLMSG_HDRLEN %d\n", (int)NLMSG_HDRLEN);
    printf("const.GENL_HDRLEN %d\n", (int)GENL_HDRLEN);
    printf("const.NLA_HDRLEN %d\n", (int)NLA_HDRLEN);
    printf("const.NLA_TYPE_MASK %u\n", (unsigned)(NLA_TYPE_MASK & 0xffff));
    printf("const.NLM_F_REQUEST %d\n", NLM_F_REQUEST);
    printf("const.NLM_F_DUMP %d\n", NLM_F_DUMP);
    printf("const.NLMSG_ERROR %d\n", NLMSG_ERROR);
    printf("const.NLMSG_DONE %d\n", NLMSG_DONE);
    printf("const.GENL_ID_CTRL %d\n", GENL_ID_CTRL);
    printf("const.CTRL_CMD_GETFAMILY %d\n", CTRL_CMD_GETFAMILY);
    printf("const.CTRL_ATTR_FAMILY_ID %d\n", CTRL_ATTR_FAMILY_ID);
    printf("const.CTRL_ATTR_FAMILY_NAME %d\n", CTRL_ATTR_FAMILY_NAME);
    printf("const.NL80211_CMD_GET_SCAN %d\n", NL80211_CMD_GET_SCAN);
    printf("const.NL80211_ATTR_IFINDEX %d\n", NL80211_ATTR_IFINDEX);
    printf("const.NL80211_ATTR_BSS %d\n", NL80211_ATTR_BSS);
    printf("const.NL80211_BSS_BSSID %d\n", NL80211_BSS_BSSID);
    printf("const.NL80211_BSS_FREQUENCY %d\n", NL80211_BSS_FREQUENCY);
    printf("const.NL80211_BSS_INFORMATION_ELEMENTS %d\n", NL80211_BSS_INFORMATION_ELEMENTS);
    printf("const.NL80211_BSS_BEACON_IES %d\n", NL80211_BSS_BEACON_IES);
    printf("const.INET6_ADDRSTRLEN %d\n", INET6_ADDRSTRLEN);
    return 0;
}
