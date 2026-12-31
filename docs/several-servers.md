# Several servers

A computer can be on more than one server, for example one at home and one on a VPS. `deskstream join` with another address adds that server and keeps the first. In the window, click **Join another** under **Servers**.

The computer is then online at all of them, and `deskstream pair` prints a link for each. Settings, paired browsers and the PIN are shared.

**Only one is used at a time.** While somebody watches through one server, the others say that the computer is busy, until everyone there has left. Several people can still watch together through the same server.

```sh
deskstream list       # your servers, numbered
deskstream leave 2    # leave one, by its number or its address
```

Leaving the only one also stops sharing. The settings are kept for the next server you join.

The computer has a different key for each server, so that none can log in to another in its name.

[`deskstream tune`](settings.md#find-the-best-settings) tests the link to the first one.
