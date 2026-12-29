## Test connection no longer changes a daemon you edited meanwhile

In the desktop app's **Settings → Daemons**, a **Test connection** result now counts only for the address that was tested. Before, when you changed a daemon's host, port, jump host or socket while the test was still running, its result could write the old machine's socket into the changed daemon and show as if it were about the new address. Test the daemon again after you change it.
