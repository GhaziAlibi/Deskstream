# Guests

A guest is somebody else who watches for as long as you share with them. Guests need no login and no PIN, and cannot come back afterwards.

## Let somebody watch

1. Open the computer [in a browser](watching.md) yourself, and open the **Share** tab in the sidebar.
2. Click **Start sharing**. The page shows a link.
3. Send the link to one person. It lets in one guest, and works once, for 5 minutes. **New invite link** makes one for the next.

**Members** lists the guests, with a **Kick** button for each. A guest you kick cannot return with the same link.

It ends for every guest when you click **Stop sharing**, close the page or lose the connection, or when the computer stops sharing its screen.

## What guests can do

Guests get picture and sound. Text, files, the microphone and switching displays stay yours.

**Mouse and keyboard** under **Members** gives them to one guest, if the computer allows input at all. With those, a guest can do almost anything you can do there, so give them only to people you trust. You can take them back at any moment.

Nothing can stop a guest from recording what they see.

## On the computer you share

These work while you share with guests in a browser:

```sh
deskstream invite              # print one more link
deskstream kick FINGERPRINT    # remove a guest; `deskstream viewers` lists them
```

The window has the same under **Sharing**.

## Good to know

- A guest's connection never lowers the quality for you.
- A guest whose browser cannot play the current codec is refused.
- Each guest adds a full copy of the stream to the server's upload.
- Behind Cloudflare Access, guests have to pass that too.
