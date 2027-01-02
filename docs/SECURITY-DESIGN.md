# CrewCraft security design

> This document is the **target design**. CrewCraft is in early development; where the code does not do something yet,
> an *Implementation status* note says so.

## 1. Principles

- **Dark by default.** The staff entrance (the server's main port) speaks only mutual TLS. A client without an acceptable certificate
  fails the TLS handshake, so it receives no HTTP response at all: no banner, no login page, no error page, nothing
  that confirms what is listening. One thing a prober does learn: in TLS 1.3 the server sends its own certificate
  before it checks the client's, so anyone who opens a handshake can read the server certificate, and with it the
  server's name and that its issuer is a private CrewCraft root. Choose a server name that says nothing you would not
  put in DNS. A client's own connection also sends that name in the clear (SNI), as any TLS client does.
- **Devices are enrolled, people are verified.** A device certificate says "this is an enrolled device of person P";
  the person's email and password and a TOTP code say "person P is present". All of them are required for a session
  (section 8).
- **No anonymous endpoint exists on the staff entrance**, including for enrollment (section 3). The planned guest and
  website-visitor entrances (REQUIREMENTS.md 2.5 and 2.8) are separate public listeners with their own limits.
- **No hand-rolled cryptography.** TLS is rustls; primitives come from the RustCrypto crates; codes compare in
  constant time.
- **Secrets are never logged.** Types that hold secrets print as `..` in `Debug`.

## 2. Keys and certificates

| Key | Where it lives | Signs |
|---|---|---|
| Root CA | Created by the server installer; the installer offers to move it offline after the issuing CA exists | the issuing CA only |
| Issuing CA | Server data directory, readable only by the server's service account | device certificates, the server certificate |
| Server key | Server data directory | TLS server handshakes |
| Device key | The client's OS key store (Windows CNG/TPM, macOS Keychain, Linux kernel keyring or an encrypted file, Android Keystore, iOS Secure Enclave), generated there, never exportable | TLS client handshakes |
| Bootstrap key | Derived in memory from an enrollment code, discarded after enrollment | one enrollment handshake |

> **Implementation status (first beta).** The desktop client does not keep the device key itself in an OS key store
> yet. It generates the key in the process (`crewcraft::device::NewDevice`) and saves it, with the device certificate
> and the server's pinned root, in one record file per server profile (`crewcraft::device_store`, task T304). Since
> task T313 that file is **sealed**: the whole record is encrypted with XChaCha20-Poly1305 under a random 32-byte key
> per profile, and that key lives in the OS key store (`crewcraft::key_vault`):
>
> | Platform | Where the sealing key lives |
> |---|---|
> | Windows | A generic credential in the person's Credential Manager, which Windows encrypts under their logon (DPAPI) |
> | macOS | A generic password in the person's login Keychain |
> | Linux and the BSDs | An item in the default collection of the Secret Service (GNOME Keyring, KWallet, KeePassXC and others), reached over the session D-Bus |
>
> The sealed file holds a version line, a random nonce and the ciphertext with its tag. The version line and the
> profile name are authenticated, so a changed byte, a record copied to another profile's name or a record opened
> with another key is refused. The private key is never written to disk in the clear, temporary files included. A
> record written before T313 is read once and saved again sealed, replacing the old file. That happens only while
> the key store holds no key for the profile: once a sealed record has been written, an unsealed file in its place
> is refused, so it cannot be swapped back in to point the app at another server.
>
> What that changes:
>
> - **Someone with the person's files but not their session** (a copied home folder or data folder, a backup, a
>   synced folder, a stolen disk read from another system, another non-administrator user who can read the file)
>   gets ciphertext only: not the device key, not the certificate, not even the server's address. To open it they
>   also need the key from the key store, which the platform protects with the person's login (DPAPI on Windows,
>   the login keychain's password on macOS, the keyring password on Linux; a GNOME Keyring or KWallet whose
>   password is empty, or that is set to unlock without one, protects nothing). A backup restored on another
>   computer or user account cannot be opened there; the person enrolls that device again.
> - **Unchanged with a compromised session.** Any program running as the person can ask the key store for the key
>   (Credential Manager and the Secret Service do not tell apps apart; the macOS Keychain may ask the person first)
>   and read the file, so it can copy the device key, as it could read it from the process. An administrator or
>   root can do the same. A copied key alone still does not open a session: signing in needs the email, the password
>   and a current TOTP code, and an administrator can revoke the device's certificate.
> - **The file permissions stay** as a second layer. On Unix the record directory is `0700` and each record `0600`;
>   the client refuses to load a record, or to read from a directory, that grants any group or other permission,
>   and refuses a symbolic link in place of a record. On Windows the record relies on the per-user data directory's
>   inherited access list, which the client does not check.
>
> **No key store.** When the client cannot open or reach a key store (for example a Linux desktop with no Secret
> Service on its session bus, or a locked key store the person does not unlock), it says so and does not save the
> enrollment; it never falls back to an unsealed file on its own. A person who accepts the weaker protection can opt
> in by creating an empty file named `plain-device-record` in the client's data folder. The client then keeps the
> record unsealed, protected by the file permissions above only, and does not open the key store; a sealed record is
> then refused, not decrypted.
>
> Records are written to a new file, synced, then renamed over the old one, so a crash leaves the old record or the
> new one. Each record carries a SHA-256 checksum inside the seal, and on load its root must match its fingerprint
> and its key must match its certificate. The key bytes are wiped from memory when a record is dropped and never
> printed.
>
> Generating the device key inside the OS key store, non-exportable where the platform allows (Windows CNG or the
> TPM, the Secure Enclave), is still the planned replacement. Until then a session running as the person can export
> the key, which is the beta's honest limit.

> **Implementation status (Android, task T403).** On Android the device key is generated inside the Android Keystore
> and is never in the app's memory or files: `AndroidKeystore` (apps/crewcraft-android) asks for a P-256 signing key
> (SHA-256 only) in StrongBox where the phone has one, otherwise in its trusted environment, and the Keystore signs
> the enrollment request and every TLS client handshake (`crewcraft::hardware_key`). The saved record (version 3)
> holds the server's endpoint, the certificates and the key's alias, and no secret; it lives in the app's private
> storage. The app reads where the Keystore says the key lives (`KeyInfo`) and logs it. A record whose key the
> Keystore no longer holds is refused, and the person enrolls again; a new enrollment deletes the old key, and a
> failed one deletes the key it made. What a hardware key does not change: any code running inside the app can still
> ask the Keystore to sign, so a compromised app can act as the device while it runs, but it cannot copy the key off
> the phone. The emulator's Keystore is software only, so the emulator test proves the flow, not the hardware.

> **Implementation status (iOS, task T422).** On iOS the device key is a P-256 key generated in the Secure Enclave and
> kept in the app's Keychain under its alias (`crewcraft::ios_keys`). The Secure Enclave signs the enrollment request
> and every TLS client handshake; the private key cannot be exported. The record is the same version 3 record as on
> Android and holds no secret. The same limit applies: code running inside the app can ask the Secure Enclave to sign
> while it runs, but cannot take the key off the phone. The simulator's Secure Enclave is simulated, so the simulator
> test proves the flow, not the hardware.

Device keys are ECDSA P-256 because it is the one algorithm every hardware key store supports (the Secure Enclave
supports nothing else). The bootstrap key is Ed25519 (software only, short-lived).

Device certificates carry: the person id, the device id, and an extended key usage for TLS client authentication.
The server forces the subject from its own records; anything the client puts in the request's subject is ignored.
Default lifetime 90 days; the device renews it (below). Revocation is immediate on the server (a revoked serial fails
the handshake) and published as a CRL for any reverse proxy in front.

**Renewal (task T242).** A device asks for its next certificate inside a signed-in session (`RenewCertificate`, on a
server that announces `FEATURE_RENEWAL`), with a certificate request signed by the key it already has. The server
takes only the public key from the request, and it must be that device's own key: the person and the device come from
the server's record of the connection, so a device cannot get a certificate for another key, person or device, and a
stolen device that is not revoked still cannot renew without its person's sign-in. The new certificate is recorded
before the device sees it. The certificate the request came in on stays good until the device first connects with the
new one, so a lost answer locks nobody out; from that connection on only the new one is accepted, and the device has
one certificate again. A device whose newest certificate is less than a day old is refused, so asking over and over
cannot fill the account journal. A certificate that has run out cannot be renewed: that device enrolls again, with a
new key. Revoking a device ends every certificate it has.

Asking in time is the app's part (task T242b). A signed-in desktop or phone app looks every hour whether a third of
its certificate's life is left (day 60 of 90). If so it asks, checks that the answer is for its own key and comes from
its server's root, saves it in place of the old one, and reopens its session on a connection that presents it; only a
saved certificate is ever used. After a refusal it asks again a day later. A device that is not signed in at all
during those last 30 days still runs out and enrolls again. The app says so beforehand (task T242d): in the last 14
days the sign-in screen says in how many days this device's access runs out and that signing in renews it. In the chat
there is a message only when a renewal was tried and did not work. Once the certificate ran out the app says that it
takes a new invitation. It goes by the device's own clock, and only while the app is open: nothing is sent to a person
whose app stays closed.

A service account's device renews the same way, with one difference (task T620h): a service has no person and no
sign-in, so its certificate alone asks for the next one, on the service's own connection. The server admits the device
again before it issues and again before it records, as it does before every request of a service. Whoever holds a
service's key can therefore keep it renewed for as long as the device is not revoked: revoke a service's device
(`service-revoke`) or remove the service (`service-remove`) as soon as its host is lost or retired. The rest is the
same: only the device's own key, the old certificate good until the new one is first used, at most one renewal a day.
The `crewcraft service check` and `crewcraft service post` commands ask from day 60, after their own work is done, and
save the answer before anything uses it.

**Clock skew (task T221b).** Every certificate the server's authority issues (`crewcraft-pki`: the root, the issuing
CA, the server certificate, the media link certificates and device certificates) starts 5 minutes before the moment
of issue (`CLOCK_SKEW_SECS`, the margin public CAs commonly use); its end is still the moment of issue plus its
lifetime. Without it a device whose clock was even a second behind the server rejected the device certificate it had
just been issued (and, on a freshly installed server, the issuing CA and the server certificate) as not yet valid.
The margin is applied once, at issue, rather than as a tolerance in each client's checks: the device's own checks and
WebPKI stay strict and unchanged, every certificate a device checks during enrollment is covered, and a certificate
that starts more than 5 minutes in the device's future is still refused. Backdating does not extend what matters if
a certificate is copied: its end does not move and revocation is unchanged. A device clock more than 5 minutes behind,
or one so far ahead that it is past a certificate's end, still fails. The bootstrap certificate the device makes for
itself has the same margin on both sides of its 3-minute life (task T221c), and the server checks its validity
against the server's own clock, in the handshake and again in `admit`, so a device clock up to 5 minutes ahead of the
server or behind it still enrolls and one 10 minutes off does not.

## 3. Dark enrollment

The problem: a new device has no certificate yet, but the server answers only mutual TLS.

The enrollment code is the bootstrap credential while its invitation is unexpired and unused.

1. When an administrator creates an invitation, the server draws 160 random bits (the code), computes
   `seed = HKDF-SHA256(ikm = code bits, salt = "crewcraft-enroll-v1", info = "bootstrap-ed25519")`, derives the Ed25519
   public key from `seed`, and stores **only that public key**, the invitation record and its expiry. The trusted
   invitation includes the code, the server name and the SHA-256 fingerprint of the root certificate's DER bytes.
   The administrator supplies the root certificate with the invitation or through the organization's trust setup,
   or the client fetches it from the server's own chain, accepting it only by that fingerprint and only when the
   chain verifies against it for the server name; fetching presents no certificate and sends no application byte.
2. The client parses the code (typos are caught by the check symbol before any network traffic), derives the same
   seed and key pair, and makes a self-signed certificate for it. Before connecting, it verifies the root certificate's
   fingerprint. The TLS handshake verifies the server chain and hostname before the client sends a request or password.
3. For a device, the verifier requires the exact active client-authentication certificate from the enrolled-device
   record and a valid chain. For bootstrap, it requires a valid self-signed certificate and proof of possession of the
   public key that matches a live invitation. Other connections fail the TLS handshake before any application reply.
   A connection uses up one of the listener's places only after this check. Until then it waits, for 10 seconds at
   most, in places of its own; when those are full, a newcomer takes the oldest one of the busiest address. So peers
   without a certificate cannot keep staff out.
4. A bootstrap connection can reach exactly two calls. The first stages the verified certificate signing request
   and password setup, then returns the authenticator setup URI. The same connection confirms the first TOTP code
   against that staged request. Every other request on the connection is closed without a response.
5. A successful confirmation commits the account, exact issued device certificate, consumed invitation and accepted
   TOTP counter together. The bootstrap public key stops matching. Only after the commit does the server return the
   device leaf and issuing certificate. A disconnect before the commit can restart setup while the invitation is live.
   If the commit succeeds but delivery fails, the invitation stays consumed. An administrator revokes the inaccessible
   device and uses the account recovery flow.

Properties: the server never stores the code; a database leak does not reveal codes (the public key does not give
the seed back); an attacker without the code cannot complete a handshake; guessing is online-only (one handshake per
guess) and rate-limited per source address and globally; 160 bits makes guessing hopeless anyway.

> **Implementation status (early development).** `server-core`'s enrollment currently completes at redeem: it burns
> the invitation and registers the device before any TOTP step, and its limiter is per source address only. The TOTP
> confirmation step (point 5) and the global limit arrive with the dark TLS server (ROADMAP M2); until then this section
> is the target, not a description of the code.

The honest limit: whoever holds the email holds the invitation, until it is redeemed. Mitigations: 72-hour default
expiry, single use, administrators see each invitation's state and can revoke it, and an optional "administrator
approves each new device" step.

### Administration while serving

`invite`, `room` and `add-member` reach a running server over a Unix domain socket, `control.sock`, inside its data
directory (Linux and macOS; task T238). It is a local channel for the server's own account, never a network listener:

- The data directory must be private (`0700`; the server refuses to open one that is not). The server creates the
  socket inside it, makes it `0600` and checks it belongs to the directory's owner. Connecting needs search permission
  on the directory and write permission on the socket, so the kernel refuses every other account (the superuser, who
  can read the directory's keys anyway, is the exception). The standard library has no stable call to read the peer's
  credentials, so the server does not check them itself; the file permissions are the gate. A command trusts a socket
  only in a private directory and only when it belongs to the directory's owner.
- A request is applied to the live account store and room journal under the same locks, and with the same checks, as
  offline: the same invitation rules, and the same refusals with the same text.
- An invitation's code goes from the server to the command once, over the socket, and the command shows it or writes
  it to a new owner-only file. If the command does not confirm it was shown, the server withdraws the invitation, as
  a failed display does offline. Nothing logs a request or a code.
- Messages are small and strict: a 4-byte length up to 4096, at most 8 length-prefixed UTF-8 fields, one exchange per
  connection within 10 seconds, answered one at a time.
- `health` (task T241) uses the same channel. Its checks write to disk and call the identity provider, the
  authorizer and the media server, so no network peer, not even an enrolled device, can ask for them. The report names checks and errors,
  never a person, a key or a token.
- A socket left behind by a crash is replaced only once connecting to it is refused; anything else at that path is
  left alone. The socket is removed when the server stops.

On Windows the Rust standard library offers neither Unix domain sockets nor named pipes, and CrewCraft's crates use no
`unsafe` code, so a Windows server has no control socket: there, these commands still need the server stopped.

### Another device, asked for from one there is (task T630)

A person signed in on one device gets an invitation for another. Where the server has their password, they give a code of
their authenticator for it: whoever finds a device open cannot add one of their own. Wrong codes count with those of sign-in, a
code that was used does not count again, and enrolling asks for the password and a later code as well. Where an identity
provider signs people in, the server has no such code; the new device has to get through the provider's sign-in. The invitation
lasts an hour, takes the place of an unused one, and is in the audit log before it is made. When any further device is
enrolled, by such an invitation or by an administrator's, the person's other sessions end before the device is added, so an
added device never goes unnoticed.

### Administration from the app (task T572)

An administrator looks after people over their own signed-in session: their device's certificate and its sign-in are checked as
for any request, and the server looks the role up again for each one, so taking it away counts at once. The role covers only
people who have none: not oneself, no other administrator and no moderator, so a stolen administrator's session cannot take
over a more trusted one. It can take over anybody else, by letting them start over and inviting them: there is no second
approval and no fresh code is asked for yet (REQUIREMENTS.md section 2.12 wants one for TOTP). What there is, is the audit log:
the entry with the administrator's name is written before anything is changed, and without it nothing is.

Ending the place of somebody who left (task T573) also changes who owns a room: an administrator can name a member of it, or
themselves when they are one. The rooms concerned are named to them, whether or not they are in them; nothing else about a room
is told, and direct messages are only counted.

In rooms they are not in (task T574) an administrator sees the name and who is there, changes roles and takes people out. They
put nobody in, through any request: somebody who could would read any room with one administrator's session, by adding an
account of their making. Making a member an owner lets that member add people, so a stolen session and a member who helps can
do that; the member could read the room already. The room's own line and the audit log both name the administrator. Direct
messages, notes and archives answer as rooms that do not exist.

The invitation is made as for the command and leaves the server once, in the answer to that request. Neither side writes it to
a log, and the app forgets it when the page is left.

### Another device of someone who has an account (task T418b)

Someone who has an account enrolls another device with a new invitation for their address, over the same two calls:

1. `Redeem` carries the password they **have**. The server checks it against the stored Argon2id hash with no lock held,
   and answers `ExistingAccount` (tag 168) whether it matched or not. No authenticator entry is made or sent. The answer
   does tell the holder of a live invitation that its person has an account.
2. `ConfirmTotp` carries a code of the authenticator they have. The password and the code are judged together, and a
   refusal (`ERR_NOT_CONFIRMED`) does not say which of the two was wrong. The code must be newer than the last one the
   account accepted, so a code that was used to sign in cannot be used again here, or the other way round.
3. One record adds the device, uses up the invitation and the code, and changes nothing else about the person.

So a stolen invitation is not enough to add a device to an account. A wrong try counts toward the same per-person delay
and ten-failure lock as at sign-in (section 4), so an invitation gives no extra guesses; its holder can cause that
delay, as a holder of one of the person's devices can. After a refusal the invitation stays usable until it expires.
Someone who lost their authenticator cannot add a device this way: they start over (section 4, Recovery). An app from before this change does not know the
answer and says that the enrollment failed; nothing has changed then.

## 4. TOTP

RFC 6238, SHA-1, 6 digits, 30-second steps (what every authenticator app supports), a skew of one step either side,
and replay protection: the server stores the last accepted counter per person and rejects that counter and older ones.
The TOTP secret is 20 random bytes, encrypted at rest with a key held by the server's service account. Repeated wrong
codes slow down (exponential delay per person) and lock the session attempt after ten failures, without locking the
account permanently (an administrator can reset).

Recovery (task T468): the server's operator lets the person start over with `person-reset`. One record forgets their
password, their TOTP secret and their binding to an external provider, revokes all their devices, ends all their sessions
and withdraws their unused invitation. The next invitation for the address then enrolls them exactly as the first one did,
with the same trust: whoever holds it, and at a provider owns the verified address, becomes that person. A key of an old
device stays banned. Rooms, messages and an authorizer's last answer about the person are not touched, so a reset does not
undo a refusal. Failed tries at the old secret do not count against the new one. The command needs the server's own account
on its host and is in the audit log. The second administrator that REQUIREMENTS.md section 2.12 asks for belongs to a reset
from an administrator's screen, which does not exist yet.
There are no SMS or email fallback codes.

## 5. Sessions and authorization

Sessions are rows in the server database (device, created, last seen, TOTP verified at, revoked). Authorization state
(roles or capabilities, when resolved, last good answer, any definitive denial) is stored server-side under the
person's lock, and read back after every write that changes it. With an external authorizer: re-check after 10 minutes,
retry after 60 seconds on failure, keep the last good grant at most 24 hours during an outage, never borrow grace for a
fresh sign-in (REQUIREMENTS.md section 4).

**Resuming a session (task T240).** A session ends after 30 minutes without a request, and 12 hours after its
sign-in however busy it is. The sign-in returns a session token (32 random bytes; the server keeps only its SHA-256),
and a device that lost its connection can reopen the same session with it instead of a password and a new code, as
long as:

- it presents the token over a TLS connection with the exact certificate of the device the session belongs to, so a
  copied token is useless without that device's private key (sealed by the OS key store, or held by the phone's
  hardware key store); and
- less than 12 hours have passed since the sign-in. The 30-minute idle limit does not apply to a resume: a phone
  in the background for an hour comes back without a code, but never more than 12 hours after the person last
  typed one.

Signing out asks the server to end the session (it is revoked and journaled), and the app forgets the token.
Revoking the device or resetting the person's authenticator ends it as before. The app keeps the token in
`resume-ticket` in its data folder, owner-only, next to the device record; a new enrollment discards it. This was the
owner's decision of 2026-11-24 ("12 h resume ticket"), weighing a fresh code on every phone reconnect against the
device-bound token.

**A person's own devices (task T469).** A signed-in person can list their devices that can still connect, end the sessions
on one or on all others, and revoke one. Whose devices they are, and which one is asking, comes from the certificate of the
connection and never from the request, so another person's number is answered like one that does not exist. The device that
asks cannot end itself this way; it signs out. The other device is refused at its next request, and media of a call it was
in ends when its heartbeats stop, after 75 seconds. This asks for no second code: whoever holds an unlocked, signed-in device can sign out or
remove the person's others, and the operator's commands are the way back (section 4). The last known use is a hint, because
the server does not write each use to its journal and forgets them when it restarts. These changes are in the account
journal but not in the audit log.

**Unsent text (task T435).** What a person wrote and did not send is the only message text the app keeps on a device.
It is in the file `unsent-text` in the data folder and is given back only to the same person at the same server; signing
out, or somebody else signing in, deletes it. Where the device record is sealed, this file is sealed under the same key
(XChaCha20-Poly1305 with a random nonce; the authenticated first line tells the two kinds of file apart), so someone with
a copy of the files reads neither. When that key cannot be had, nothing is kept. On a phone the text is in the app's
private storage and not sealed: other apps cannot read it, and Android does not back it up, but an iPhone's backup
includes it. For a person who opted out of the key store the file is protected by its permissions only, like the record.
A session that is lost or runs out keeps the text, because the person did not choose to leave.

## 6. The web client

A browser can only present a client certificate from its OS certificate store. The desktop client (D2) registers the
device certificate there (non-exportable where the OS allows it) so a browser on that machine can open the web client.
During first-run setup the server also serves its setup wizard on its loopback address without client certificates,
reachable only from the server machine itself; the wizard closes once the first administrator is enrolled.

### Lab browser guest lobby

The [lab guest lobby](MEETINGS.md#browser-guest-lobby-planned-lab-contract) uses its own HTTPS
listener and server identity. It starts only when a loopback address and matching origin are
explicitly configured. It exposes the guest page and the guest API operations of that table. The staff
listener still requires a client certificate before sending application data. Guest proof confers
authority over a single visitor record and never grants a staff session.

The browser uses same-origin JSON requests. The listener checks the configured host on every
request and the origin on JSON POSTs. It uses the direct socket address for rate limits.
Credentials remain in request bodies or authorization headers and the page keeps them in
memory. Response and error bodies have fixed bounds. A guest in the call is told a colleague's call key and a
name, never their address (task T370k). The lab accepts synthetic state only.
A public listener needs its own review and deployment decision.

## 7. Status codes and existence

As REQUIREMENTS.md section 4: a resource in a room you are not in is 404, never 403; guests' failures are one indistinguishable 404.

Two exceptions, accepted. Making a group room (T317) answers with the new room's short name, and a name already taken gets
a number (`plans-2`). So someone with an account can learn that a room of that name exists or once did, but not who is in
it or anything said there. The alternative, a random ending on every room, would make every room list harder to read.

A direct message (T318) is left out of that: that two people talk at all is private. Its short name has dots in it,
which no name a person types can produce, so making a group cannot run into one. A direct message made before T318, by
continuing an archive, keeps the plain name it got then (`ana-and-bo`) and can still be run into.

A service account that people may write to (T552, `service-direct`) is one of the two in a direct message like a person, and
reads it: what is written there is written to the program behind it, and the room says so in its first line. The server
lets no app put a service in any other room, and a direct message of two people never gets one.

A service may suggest a message to such a person (T553). The server never sends one by itself: it becomes a message only by
a request from the person's own signed-in session, which carries the words, so what is posted is what the person's app
showed, also when the service took it back meanwhile. A service cannot change a suggestion, sees only its own, and reads
nothing through one: the message it answers must be one it may read. The room is not told who wrote the words, as with
anything a person pastes.

A service that the operator lets look (T554, `service-look`, off at first) reads every room without being in it, through the
same code as a moderator and with the same audit entries, written before a page is sent. It is refused direct messages as
rooms that do not exist: two people talking is not a program's to read unless one of the two is that program. A stolen device
key of such a service reads the server's rooms until `service-revoke`, so keep it on a host you trust that far. The app says
under the members of each room that a service can read it.

And anyone signed in can find the address of everyone who can still use the server, whether or not they share a room: the
search for people to put in a room lists them, 50 at a time, and making a room refuses any other address. It is a first
part of the staff directory (REQUIREMENTS.md section 2.17), so enroll only people who may see it. Browser meeting guests
cannot search.

Anyone signed in can make a room and put anyone with an account in it, without asking them first. The journal keeps who
made it and when, and one person makes at most 30 a day, so one account cannot bury the others' room lists.

Anyone signed in can also open a direct message with anyone who has an account. The other person is not shown it until
something is in it, and one person starts at most 200 a day this way; continuing an archived
conversation counts towards that but is never refused. Nobody can block another person yet. The two people in a
direct message have the same rights over it. Notes to oneself are kept on the server like any room: private from other
people, not from whoever runs the server.

Who is in a room (T319a). Every member can list a room's people and their roles; someone outside is answered exactly
as for a room that does not exist. Adding, removing and roles are for the room's admins and owners: an admin changes
nobody at or above their own role, and a room keeps at least one owner who can still sign in. Anyone can leave. Only
someone with an account who can still use the server is added or made an owner, and a room is filled to 251 people. A
direct message, notes and an archive keep their people; a room that was a direct message and has someone else in it
lets people go and takes nobody new. A role change names the role the asker last saw, and is refused when it is no
longer that, so two admins cannot undo each other without seeing it.

Each change is one journal record and one line in the room, in the server's words. A line is text, never markup, is
nothing to read (no unread count, no notification) and is not searched. A change takes one message from the person's
message allowance, and a refused one takes none, so the refusals cannot be used to use up or to measure anything.
Someone removed is out of the room's call at once, the open guest links of the meetings they made there close, what
their activity kept of the room goes, and continuing an archive is no way back into a room someone took them out of.
Their app is told nothing it could not ask: its next request for the room is answered as for a room that does not
exist, and it drops the room. An app from before this is told only that something happened in the room.

A room's name and topic (T319c). A room's admins and owners give it another name (1 to 64 characters) and a topic (up
to 200, or none); both are one line of plain text with no control characters, shown as typed and never as markup.
Someone outside the room is answered as for a room that does not exist, before anything they sent is looked at. A
direct message, notes and an archive are named for their people and are refused. The short name every request knows a
room by never changes, so a rename moves no message, file, link or permission. Each change is one journal record and
one line in the room, takes one message from the person's allowance, and a refusal or the text the room already has
takes none. A person's apps are told the names and topics of their own rooms only, with each room list. The app shows
no two rooms with the same text: a room that shares its name with another room, or with the person a direct message
is with, is followed by its short name. A name or topic with a character that draws nothing or turns the text around
(zero-width spaces, word joiners, soft hyphens, fillers, direction marks and overrides) is refused, in the name a room
is made with too, so a name is not made to read like another by a character nobody sees; the joiners and selectors
that shape letters and emoji are kept. Look-alike letters of another alphabet are not detected: two names can be
different text and look the same. Only a room's admins and owners name it and only its people see the name, so such a
name reaches the people its author already shares that room with.

An archived room (T509). A room's admins and owners archive it and restore it; the same journal record and the same line
in the room say so, and the same refusals come first. Until it is restored nobody posts, edits, deletes, reacts, pins,
uploads, calls or schedules in it, whatever their role: the server refuses it with the check that protects imported
archives. Reading, searching, reporting a message, and who is in the room go on as before, and a moderator can still
delete a reported message, so archiving a room keeps nothing from them. A room with a call open is not archived. A
conversation that is or was a direct message is not either: with two people left in it, nobody could restore it. Only a
person's own app is told which of their rooms are archived.

Who can write in a room (T521). A room's admins and owners say it, in the same journal record and with a line in the
room: everyone, only admins with replies by everyone, or only admins. The server holds a member to it when they post,
quote, forward, attach, ask a poll, pin, or have a message sent later, which is checked again at its time; replies follow
the second and third rule. Admins and owners are free of it, and so is a service, which is in a room to post there.
Changing or deleting what one wrote before, reactions, votes, calls and meetings are not posts and stay as they were. An
admin or an owner can let a single member post all the same (T540), with a line in the room; a guest cannot be let. That
ends when the member leaves the room or is taken out, when their role changes, and when everyone is let write, so a later
rule starts without exceptions. A service is let only suggest messages in the same way (T555), in any room but a
conversation of the people in it: then every post and reply of it is refused, whatever its role, until an admin lets it post
again. That does not end when it leaves the room or its role changes, and it can be said before it is in the room. In a channel of a team it is said for that channel alone. A conversation that is or was a direct message takes no such rule. An app from before this feature is not told the rule and
its posts are refused.

Teams and channels (T533). A team is a set of rooms, and its people are the people of one of them, General. There is no
second list that could disagree: whether somebody may read or write in a channel is still asked of that channel's own
members, and every change to who is in General makes the other channels' members equal to General's in the same step and
the same journal record, live and on replay. So whoever is taken out of a team, leaves it or loses their account is out
of every channel at once, with their calls and the guest links they made there. Nobody is added to or taken out of a
single channel, by an app or by the operator, but for a service, which is put in one room at a time and follows no team.
A team's owners and admins add channels, and name the team and its channels; to anyone who is not in the team it
does not exist. One person makes 200 channels a day at most, and a team has 100. As with a room, the short name of a new
team or channel tells who makes it whether that name was taken.

A channel shared by several teams (T539) has the people of all of them, made equal to the teams' General rooms in the same
way: whoever leaves one team is out of the channel unless another of their teams is in it. Sharing gives everyone in the
other team all that was ever written there, so it takes somebody who leads both teams, and the app asks first. Whoever leads
either team can stop it alone, so nobody's people are kept in a channel against the will of who leads them. A leader of
another team is a member in it, with no say over its messages, name or people. An app of whoever is in the channel is told
the names of the teams that share it.

A room's library (T541) has no rights of its own: whoever is in the room now reads it, and whoever may start a post there
now changes it, asked at each request. So who is taken out of a room is out of its library in the same step, and who comes
in reads all of it, earlier versions and the bin too. What somebody puts there from a message or another library is a copy:
the server makes it only from a file they can read at that moment, and it stays when the first one is deleted. To take a
file back from everybody, its copies are deleted too, and the bin keeps each for 30 days.

The file manager reaches libraries through the app and not through the server (T548 to T550), because the key of a
device stays in the app. While somebody has them open, the app listens on 127.0.0.1, which other accounts of the
computer and pages in its browser can reach too. So its address has 128 random bits, new each time, and without them
everything is answered as not there. A request with another host name, or with the headers a browser adds for a page, is
refused, and a file is sent as a download, never as a page. Systems show that address to other accounts: macOS in the
list of what is mounted, Linux in the words a program was started with. So on both the app asks the system whose program
made a connection, and serves only the same person's. Programs of the same person can read the address, as they can read
the rest of the person's files. What waits to be sent is in a folder that only the person can open, removed at the end;
after a crash it stays with the other temporary files.

## 8. Standalone accounts, and a shared 2FA for mail clients (proposal)

CrewCraft owns its accounts. It needs no outside identity system to run; the OIDC and authorizer plug-ins (SPEC.md
section 3) stay optional for organisations that already have one.

**An account** is a normalised email address (the identity, `crewcraft-accounts::identity`), a password checked by the
server's configured **password source** (below), exactly one TOTP enrollment (section 4) and the person's enrolled
devices. The password step comes right before the TOTP step in enrollment (SPEC.md section 2).

**Signing in** takes all of: an enrolled device certificate (the TLS handshake), the email, the password and a TOTP code.

- Every failure gets the same answer ("email, password or code not accepted") in the same time. When the email is
  unknown the server still verifies against a fixed dummy hash, so sign-in does not reveal which addresses exist.
- Wrong passwords count toward the same per-person delay and ten-failure lock as wrong codes (section 4).
- With the `own` source, a hash with old parameters is replaced at the next successful sign-in
  (`password::needs_rehash`).

### One authenticator entry, one verifier

This section is a proposal, not a partnership: it uses MailCraft (an independent open-source mail, calendar and contacts
client by UCS Care Group, https://github.com/UCS-Care-Group/mailcraft) as the worked example. MailCraft has no accounts of its own. The credentials it keeps
belong to the person's mailbox (Exchange, Microsoft 365, IMAP) and live in the OS keyring. CrewCraft never sees them.
The two apps tie together through the **person's email address**, and the CrewCraft server is the single place that
checks the password and the TOTP code for both.

1. The CrewCraft server is an OpenID Connect provider for companion apps, on its usual dark mutual-TLS port. It
   supports the authorization-code flow with PKCE S256 only (RFC 7636), public clients, and loopback redirects
   `http://127.0.0.1:<port>/` (RFC 8252).
2. MailCraft's "Sign in with CrewCraft" opens the system browser at the authorize URL.
   - The browser presents the device certificate that the CrewCraft desktop client registered in the OS store
     (section 6).
   - On a machine with no enrolled device the handshake fails and nothing answers. That is the dark rule, not a bug:
     enroll the machine first.
3. CrewCraft's sign-in page asks for the email, password and TOTP code, then redirects with a one-time code that lives
   60 seconds.
4. MailCraft exchanges the code, with its PKCE verifier, for an ID token that lives 10 minutes. The token carries:
   - `sub`, the person id;
   - `email`, normalised;
   - `amr = ["mtls", "pwd", "otp"]`;
   - `aud`, the companion app's client id.

   Optionally MailCraft also gets a refresh token bound to the device certificate (RFC 8705) that expires on the same
   14-day re-ask schedule as CrewCraft sessions.
5. MailCraft uses the token for two things:
   - to unlock its profile;
   - to link a mailbox to the person. It links only a mailbox whose address normalises to the token's `email`, and
     asks the person to confirm any other.

   Revoking the person or the device in CrewCraft ends both apps' sessions.

**Why one verifier, and not a TOTP secret copied into both apps:**

- A copy doubles the places the secret can be stolen from.
- Replay protection needs a single last-used counter. Two verifiers would each accept the same code once.
- A reset or a revocation would have to reach two places.

So the authenticator app holds one CrewCraft entry, and it serves both apps. Rejected alternatives:

- exporting the `otpauth://` secret to MailCraft;
- a shared crate that verifies codes locally in each app.

### The password source

The recommended default is **the mailbox password**: people sign in to CrewCraft, and through it to a companion
mail client such as MailCraft, with the password of the mailbox their account's email belongs to. There is one password to remember and
one to reset, and both live at the mail server.

The server has one setting, `password_source`:

| Value | Checks the password by | Stores |
|---|---|---|
| `mailbox` (the recommended default where a mail server exists) | one login to the configured mail server: EWS (an authenticated `GetFolder` on the inbox) or IMAP (`AUTHENTICATE PLAIN` over TLS, then `LOGOUT`) | no password and no hash |
| `own` (an install with no mail server) | Argon2id (`crewcraft-accounts::password`) | the PHC string only |

The installer asks which to use. A public product cannot assume a mail server, so `own` stays available, but it is not
a fallback: a server uses exactly one source, and a `mailbox` server never accepts a stored password.

How a `mailbox` sign-in works:

1. The device certificate is checked first, in the TLS handshake. Nothing below happens for an unenrolled device.
2. **The TOTP code is checked before the mail server is contacted.** A person without the authenticator never causes a
   mail-server login, so CrewCraft cannot be used to guess mailbox passwords or to lock directory accounts. The answer
   is still the uniform one, so it does not say which factor failed. The per-person delay and ten-failure lock
   (section 4) apply before the mail server is asked, too.
3. The server logs in to the mail server as the person: the login name is the normalised email unless the server's
   config gives a template. TLS to the mail server is always verified, against the system roots or a certificate
   pinned in the config. There is no skip-verify option.
4. The password exists only in memory for that one request. It is never stored, logged, cached or hashed, so a stolen
   CrewCraft database holds no password material.
5. If the mail server cannot be reached, sign-in fails closed with "sign-in is unavailable, try again later", which
   does not depend on the account. Sessions already open continue until their re-ask time. The server's health check
   connects to the mail server (TLS and capabilities, no credentials) so an outage shows up at once.

What follows from it:

- Enrollment needs no new password: the person types their mailbox password once and the server checks it, which
  also proves they hold the invited address.
- A password change or reset happens at the mail server and applies to the next CrewCraft sign-in. CrewCraft has no
  password-reset flow of its own in this mode.
- A disabled mailbox stops new sign-ins at once. Open sessions end at their next re-ask, or immediately when an
  administrator revokes the person.

Choosing `mailbox` accepts these costs, which are stated here so they stay visible:

- Sign-in depends on the mail server being up.
- The chat server sees mailbox passwords in memory during sign-in. A compromised CrewCraft server could capture them
  as people sign in, which a server with its own passwords would not expose.
- One stolen password now reaches both mail and chat. The device certificate and the TOTP code still stand between
  that password and a CrewCraft session.

**MailCraft's side** is a generic OpenID Connect sign-in. MailCraft already runs an OAuth 2.0 sign-in for
Microsoft accounts, so this is the same shape pointed at a different issuer. It is proposed to MailCraft as a generic
feature, so it is not CrewCraft-specific code.

First test-defined pieces: `tasks/T007-password-hash` (the `own` source), `tasks/T008-email-identity` and `tasks/T009-pkce` (the server's
PKCE check).

## 9. Signing in through an external OpenID Connect provider (plan, task T611)

An organization that already has an identity provider can let people sign in with it instead of a CrewCraft password
and code (REQUIREMENTS.md section 4, "Identity provider"). The checks are built and tested in `crates/oidc` (T610), and
the external authorizer's rules in `crates/authz` (T600, contract in [AUTHORIZER.md](AUTHORIZER.md)). This section is
the plan for joining them to the sign-in path. Nothing here weakens the device rule: **a session still needs an enrolled
device's certificate in the TLS handshake**; the provider replaces only the password and the TOTP code.

**Configuration (server).** `[identity] source = "oidc"` with the provider's exact `issuer`, the `client-id` of a
*public* client (no client secret anywhere: RFC 8252 section 8.5, PKCE instead), and `require-mfa` (`"yes"`, the default,
or `"no"`: the ID token's `amr` must contain `mfa`, because the provider's second factor stands in for CrewCraft's TOTP).
`apps/crewcraft-server/src/identity_config.rs` shows the whole file, `[authorizer]` included. The server
fetches the discovery document and the keys over https, caches them, and fetches the keys again at most once a minute
when a token names a `kid` it does not have. Its health check (`crewcraft-server health`, SERVER.md section 5) fetches
both afresh and asks the authorizer for a decision, so an outage of either shows at the next check.

**The flow (native apps, RFC 8252).**

1. Over its mutual-TLS connection, the app asks the server to begin an external sign-in. The server answers with the
   issuer, the client id, the authorization endpoint and a fresh **nonce bound to this device's certificate**, valid
   for 10 minutes and usable once.
2. The app makes the PKCE pair and a state value, listens on a loopback port (`127.0.0.1`, a random port, one request
   only), and opens the system browser at the authorization URL. Embedded web views are not used (RFC 8252 section 8.12).
3. The provider redirects the browser to the loopback port with a code. The app accepts the request only with the
   state it made, then sends the code, the PKCE verifier and the redirect URI to the server, over the same
   certificate-gated connection.
4. **The server exchanges the code** at the provider's token endpoint and verifies the ID token itself:
   `crewcraft_oidc::verify_id_token` with the nonce it issued for this device and `require-mfa`. The app never holds
   or forwards an ID token, so a token stolen elsewhere cannot be replayed through CrewCraft.
5. The server looks up the account **bound to that issuer and subject** (below). With an external authorizer
   configured, it asks it (`purpose: sign-in`) and applies `crewcraft_authz::Record::sign_in`: no fresh `allow` with
   `use`, no session. Then it issues the same session as a password sign-in, bound to the device certificate, with the
   same resume ticket (section 5).

**Binding accounts to the provider.** An account is bound to the provider's `(issuer, subject)` pair, never to an email
address (an address can be reassigned). The binding is made once, at enrollment: an invitation for a server in `oidc`
mode is redeemed by an external sign-in instead of choosing a password and setting up TOTP, and the subject of that
sign-in is stored on the account. After that, only that subject signs in to it; an ID token for another subject with
the same email is refused. An administrator can re-bind an account (audited).

**Enrolling through the provider (task T611i).** On a server whose `identity.toml` sets `source = "oidc"`, the
bootstrap connection (section 3) takes a third pair of calls in place of the password and the authenticator:

1. `RedeemExternal { device_name, csr }`: the same checks as `Redeem` up to staging (invitation live, CSR, limits), but no
   password. The server answers `ExternalStart { issuer, client_id, authorization_endpoint, nonce }` with a fresh
   nonce bound to **this bootstrap key**, valid for 10 minutes and usable once. Nothing durable changes.
2. The app runs steps 2 and 3 of the flow above (PKCE, state, loopback, system browser) while the bootstrap connection
   stays open, as it does today while the person reads the authenticator code. The connection's confirmation window is
   at least the browser timeout.
3. `ConfirmExternal { code, verifier, redirect_uri }` on the same connection and the same staged attempt. The server
   exchanges the code, verifies the ID token with the nonce it issued for this bootstrap key and `require-mfa`, and then
   checks, in this order, refusing with a generic error and nothing durable changed:
   - the token's `email` equals the invitation's address (case-insensitive), so a colleague who obtains the link cannot
     bind their own provider account to someone else's invitation (the subject, not the email, is what is stored);
   - no account is bound to that `(issuer, subject)` already; for someone who is enrolled, their account is bound to
     exactly that pair (below);
   - with an authorizer configured, a fresh `allow` with `use` (`purpose: sign-in`). The decision is not stored here (the
     person does not exist yet); the first sign-in asks again and stores it.
   One `activate` then commits the invitation, the person (no password, no TOTP secret), the device and its exact leaf,
   **and the binding** together (`AccountOp::ActivatedExternal`, one journal record, so an account never exists
   unbound). Only after it returns `Ok` is the leaf sent as `Activated`.

**Another device (task T418a).** Someone who is enrolled enrolls another device the same way, with a new invitation for
their address. The provider's sign-in must be the identity their account is bound to: an address alone, on another
provider account, gets nothing, and the invitation stays usable. The record adds the device and changes nothing else about
the person. The earlier devices go on working, up to ten.

**One link for everybody (task T637).** An operator can make a joining link: an enrollment link whose key stands for no
address but for one to ten domains, for at most a year, one at a time (`AccountOp::Joining` keeps its public key, domains and dates).
A device that has it is answered as one with an invitation is, so the server stays silent to everybody else. The two calls
are the same, with these differences:

- Many people have this bootstrap key. Each attempt therefore gets a key of its own, a hash of the link's key, the device's key
  and 20 random bytes: the nonce belongs to it, and one person's attempt neither ends nor finishes another's. An attempt is
  forgotten after 10 minutes, or when the link ends.
- The address comes from the ID token, so `email_verified` must be true and the address at one of the domains (not one
  below it). The link is checked again after the provider answered.
- Neither the address nor the `(issuer, subject)` may have an account: the link makes accounts and never adds a device to one.
- An invitation for that address, under the attempt's key and valid for a minute, is then written and used by the same
  connection, so everything above about `activate` holds. Nothing is written for anybody who is refused.

Whoever gets hold of the link can see the server's certificate and sign-in, and is stopped by the provider, as anybody without an
account there is. The provider's word about addresses decides who gets in; the authorizer, when there is one, is asked as above.

On an `oidc` server, `Redeem` (password and authenticator) is refused, and on any other server `RedeemExternal` is
refused (`ERR_WRONG_PATH`), so a server has exactly one way in. The app's enrollment screen offers both ("Enroll this
device" with a password, "Enroll with your organization" with only the link) and says which one the server wants when
the other is tried; the server, not the app, decides. Signing in afterwards is the flow above. An account enrolled this
way has no CrewCraft password or code, so it cannot be signed in to any other way. The app remembers in its data folder, in
the file `sign-in-way`, that the person got in through their organization, and then asks for the email address only, with a
button for a password instead (T523); this says nothing to the server. A server with a provider keeps each
bootstrap connection open for up to 330 seconds (the app's window), so the person has five minutes in the browser.

**While signed in.** The session layer re-checks the authorizer by the T600 rules (10 minutes, 60-second retry, at most
24 hours of grace from the last confirmation, none for the visitor module). A `deny` ends the person's sessions at the
next check; signing out and device revocation work as before.

**What is built (tasks T611a to T611j).** The opening and reply for steps 1 and 3 in `crewcraft-proto`, the account
binding and the authorization record in the account store, an https client on the server (`crates/https`) for
discovery, keys, the token exchange and the authorizer, the server's sign-in and its `identity.toml`, and in the app the
loopback listener, the browser launch, the whole flow, and the sign-in screen's "Sign in with your organization" button
with a Cancel while the browser page is open (the connection worker runs the flow; cancelling or closing the app ends
the wait at once). Enrollment through the provider (T611i): the bootstrap messages, the account store's one-record
activation with the binding, the bootstrap connection's external path (provider calls with no lock held), the server's
nonces per invitation, and the app's "Enroll with your organization"; an end-to-end test enrolls, signs in and chats
against a running server with a provider that signs real ID tokens. The recheck while signed in (T611j): each request
of a bound person checks the stored record, asks the authorizer again when it is due (with no lock held), stores the
answer first, and a refusal ends that session in the store, so it cannot be resumed. **Still to build:** an administrator re-binding an
account (audited), and the invitation link naming the way in so the app can show only the right button.
