# Phone, desktop and Vynkor Cloud

## Link the computer to an account

Open **Settings → Account** and link the account. Confirm in the browser of this
computer, or scan the QR code with the phone's camera. Compare the code and the
computer's name on the site before you confirm. Opening the browser again keeps
the same code; cancelling removes the QR code and stops waiting.

The QR code holds only the public confirmation link with the user code. The
secret used to ask the server and the token it returns stay in the app core. A
device can be unlinked on the site.

## Connect a phone to this computer

1. On a host, open **Devices** and pair a device.
2. Choose the local network, or **Over the internet** to reach this computer from
   any network through Vynkor Relay. A kernel with `bind: 127.0.0.1` in its config is
   not reachable from the local network, so only the internet way is offered.
3. Set a name and the rights. Guest rights are enough to talk to the assistant.
4. Create the QR code and scan it in the Vynkor app on the phone. It works once.
   While it is valid, anyone who has the link can get the chosen rights.

## Vynkor Relay

A home computer usually cannot be called from outside: the router lets nothing
in. With Relay the computer keeps a connection to `relay.vynkor.win`, the phone
calls the same address, and the relay passes the bytes between them. No port is
opened and nothing is set up on the router.

- **Who can use it:** anyone with a Vynkor plan, from the smallest one, on Linux and
  on a Mac, once signed in under Settings → Account. One account may use it on 20
  computers. When a plan ends, Relay stops within three days.
- **What it sees:** when a phone is connected and how much passes. Not what: the
  phone and the computer speak TLS with each other through it, and the phone
  accepts only the certificate from the QR code. The same kernel checks apply as in the
  local network.
- **When it works:** while this computer is on and Vynkor runs. It is off until you
  choose it, and then stays on over restarts. **Devices → Vynkor Relay** turns it
  off, which ends the connections at once, and on again for the same phones.
- **Phones of the same account** can ask to connect without a QR code while Relay
  is on. This computer shows the phone's name and a code to compare; nothing
  happens without **Allow**.

In a terminal: `vynkor-desktop ctl devices pair Phone --relay`,
`ctl devices relay`, `ctl devices relay off`.

The route key and the certificate are in `<data dir>/desktop/relay/keys.json`,
readable only by you. Without that file a new one is made, and phones that were
paired over the internet have to be paired again. The connector is
`crates/app-core/src/relay.rs`.

### A connector of its own (Linux)

If `~/.local/bin/vynkor-relay` and `~/.config/vynkor-relay/host.key` exist, the app
leaves the relay to that program: it takes the address from
`vynkor-relay -mode url` and starts the user service `vynkor-relay.service`. With
`VYNKOR_RELAY_URL` set it only uses that address and starts nothing.

## Connect the desktop to a cloud server

The server card in **Settings → Account** shows its state and resources. To
connect, create a one-time link on the server's page, choose to connect a
computer in the app and paste the link. After a restart the desktop is a client
of that server. Signing in alone does not change the computer's role.
