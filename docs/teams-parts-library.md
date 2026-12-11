# Team files in the Parts library

Open the Parts library and choose a source from its header. On desktop, **This computer** browses a
local folder. Team sources show the projects and folders your account can access, with **Recent**
and **Shared with me** available too. The library is closed by default; unread badges appear on its
button and the matching source.

Select a file to see its details, or double-click it to open it. Preview-only files open in the
read-only viewer. Linked insertion of team files is disabled until those links can be preserved when
a design is reopened.

## Sign in on desktop

Open **Settings > Team accounts** (also available from the File menu), enter the server's base HTTPS
address (for example, `https://cad.example.com`), and choose **Continue in browser**. A loopback
HTTP address also works for local testing. Complete sign-in and approve the device in your system
browser, then return to SolidCraft.

SolidCraft keeps this device's refresh credential in the OS keychain. If the keychain is locked or
unavailable, unlock or restore it and try again. There is no plaintext credential fallback.
**Cancel** ends a pending sign-in; **Open browser** reopens its authorization page.

In the browser app, team files use that server's existing browser session.

## Open, save and review

In team mode, **File > Open** and **Save As** use the server picker. The picker's computer option
opens the local chooser. Each open tab keeps its own server, account, file and version: browsing
another source leaves its save destination alone. A failed or conflicting save leaves the tab
unsaved. Save As switches the tab to the new destination after a successful write.

**Review** shows the server's comments for the bound file. Notes and replies accept up to 4,000
characters. Team comments do not support image attachments.

**Sign out** forgets this device's local credential and asks the server to revoke it. Open designs
and unsaved work stay open. When offline, the device may remain authorized on the server; use
**Manage devices in browser** when connected. That page lists device sessions and personal access
tokens, using the account signed in to the browser.

Server administrators can find the protocol and setup details in [Teams API](teams-api.md) and the
access rules in [Teams permissions](teams-permissions.md).
