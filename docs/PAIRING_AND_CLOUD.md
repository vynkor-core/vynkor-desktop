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
2. Choose the local network, or Cloudflare Relay for access over the internet.
3. Set a name and the rights. Guest rights are enough to talk to the assistant.
4. Create the QR code and scan it in the Vynkor app on the phone. It works once.
   While it is valid, anyone who has the link can get the chosen rights.

The relay needs this computer to be on with the kernel running. Cloudflare ends
the TLS connection and can see the data that passes. The connector on the
computer checks the local certificate; the phone checks the relay's public one.

### The relay on Linux

For a registered host the app takes the address from
`~/.local/bin/vynkor-relay -mode url` and starts the user service
`vynkor-relay.service`. The service must use the same key and domain, and its
`-kernel` option must match the port and TLS of the local kernel. A running
service alone does not prove that the route works from the internet.

If another service runs the connector, pass its address in `VYNKOR_RELAY_URL`;
the app then starts nothing itself. The local network choice always connects
directly.

A new host has to be registered by the operator of the relay. The private key
stays on the host. The connector and the relay are not part of this repository.

## Connect the desktop to a cloud server

The server card in **Settings → Account** shows its state and resources. To
connect, create a one-time link on the server's page, choose to connect a
computer in the app and paste the link. After a restart the desktop is a client
of that server. Signing in alone does not change the computer's role.
