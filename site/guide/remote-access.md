# Remote access

From version 0.2.0, a phone that you paired can control the app on your computer: see [The phone app](./phone). Remote access is the part of the desktop app that lets such a phone in. It is off until you turn it on.

Remote access is a preview with no promise. On 31 December 2026, no part of the phone app had run on a real phone, on mobile data or through a public relay. On that day, no run had used the real key store of a system, and on Windows and Linux the tray, the login item and "Keep the computer awake" had run only with fakes in tests. The computer must be on and awake, and the app must run on it.

## Before you turn it on {#before}

Read these sentences. The settings group shows them next to the switch, and the question "Turn on remote access?" repeats the first three:

- "A paired phone can do almost all that you can do at this computer. Pair only your own phone."
- "The company that runs the relay can see your IP address and when you use the app, but not what you write. A relay that does not follow its protocol can also show all the IP addresses of this computer, also those of your local network, to a device of its choice."
- "While remote access is on, a device that knows the address of this computer in the app can find its IP addresses. A removed phone and a person who saw the QR code know this address."
- "If you lose your phone, remove it at the computer as soon as you can. From the phone app you cannot let a phone in, only remove one."

On Windows and Linux the app also shows this warning, before the switch goes on:

> "On this system, a program that runs as your user can turn on remote access and let in a device of its choice. An agent is such a program when it runs a command with no sandbox: on Full auto, after 'Allow once' or an 'Always allow' rule, and each allowed command of a Codex agent. The app tells you at each start which phones are paired."

On macOS such a program can read the keys of remote access only after you allow it in a question of macOS. On each system, no bus tool and no other path in the app lets an agent pair a phone or turn on remote access.

Your system can ask a question at the first start of remote access. On macOS: "macOS can ask if the app may find devices on your local network. If you refuse, the relay still works." On Windows: "The Windows firewall can ask at the first start. If you refuse, the relay still works."

## Turn it on {#turn-on}

1. Open **Settings**, group **Remote access**.
2. Turn on the switch **Remote access**.
3. Your computer shows the question "Turn on remote access?". Read it, and click **Allow**.

The first time, the app makes the keys of remote access in the key store of your system: the macOS Keychain, the Windows Credential Manager, or the Secret Service on Linux. While it reads them, the page says "Your computer can ask for your permission to use the key." On Linux with no Secret Service, remote access cannot turn on. The page then says why: this is read from the code, and no run on Linux showed it.

These keys are the one exception to the rule that the app stores no credential. The app never logs, shows or exports them, and never gives them to an agent.

To pair a phone, see [Pair a phone](./phone#pair).

## The settings {#settings}

The group **Remote access** has these parts:

- **The switch** and the state: Off, Starting…, On, or Not on with the reason and **Try again**.
- **Pair a phone**: see [Pair a phone](./phone#pair).
- **Paired phones**: the name of each phone, "Paired on …", "Last seen …" and its short key ("Key …", 8 characters). A phone that is connected shows **Connected now**. A new phone shows **Not confirmed** until its first connection, and the entry ends after 10 minutes with no connection. **Remove** removes a phone after a question, and its connection ends. After you turn remote access off, the list and **Remove** stay until the app quits, and **Remove** works while remote access is off. After a start of the app with remote access off, the list shows no phone and no **Remove**, only "The list of paired phones shows when remote access is on." (issue #636). The app holds at most 8 phones.
- **Start at login** (while remote access is on): "The app starts with no window when you log in. It turns off when remote access turns off." The switch shows what your system says. When remote access is off and your system still has the login item, the switch shows with "Remote access is off, but the app still starts at login. Turn the switch off to stop it." The app changes the login item only when you change the switch, or when you or a phone turn off or reset remote access: it never adds a login item again that you removed in the settings of your system. When the system does not answer, the page says "Your computer did not say if the app starts at login. The switch shows the last state that the app knows." On macOS, an item that you turned off with "Allow in the Background" in System Settings can still show as on. On Linux, an item that your desktop turned off with a key in the file can still show as on.
- **Keep the computer awake**: **While agents work** (the default), **While remote access is on**, or **Never**. "It has an effect only while remote access is on. It stops only the sleep of an idle computer, not of the screen. A laptop still sleeps when it is closed, and a computer that sleeps cannot be reached."
- **Own relay**: see [Relays](#relays).
- **Reset remote access…**: "Your computer asks first. The app makes a new key and forgets each paired phone. Each phone must pair again." It works also while remote access is off, and it does not turn remote access on. It also turns remote access and **Start at login** off, and sets **Keep the computer awake** and **Own relay** back to their defaults. See [If you lose your phone](./phone#lost-phone).

After a start of the app with remote access off, the page says: "“Keep the computer awake” and “Own relay” show when remote access turns on. Only then does the app read their stored values."

## The window and the tray {#tray}

While remote access is on, a close of the window does not end the app: the window goes away, and the agents and the phones go on. The first time, a panel says how to quit. A tray icon (on macOS in the menu bar) shows "Open AI Chatrooms", the count of connected phones, "Turn off remote access" and "Quit AI Chatrooms". **Quit AI Chatrooms** asks first while agents work. On macOS, a click on the icon in the Dock also shows the window.

On Linux the window is minimized, not hidden. Some Linux desktops show no tray: then turn off remote access, and close the window.

When remote access turns off, the window comes back. With remote access off, a close ends the app as before.

## Relays {#relays}

The phone connects to your computer directly when it can, for example on the same Wi-Fi. Else the encrypted packets go through a relay.

- **The public relays.** With no own relay, the app uses the free public relays of the company behind iroh (the network library of the app). The company says that they are for "development and hobby use only", with a speed limit and no promise of service, and: "We recommend against using public relays for sensitive or confidential data." The content of your connections is encrypted from end to end, so the relay cannot read it. But the relay sees the IP addresses, the times and the amounts of data.
- **Own relay.** "One https URL of a relay that you run. Leave it empty to use the public relays. The QR code gives it to the phone, and a paired phone finds a new relay through the lookup." The relay program of iroh is open source. The app has no access token for a relay.
- **The lookup service.** Next to "Own relay" the page says: "With an own relay, the app still uses the public lookup service of the company behind iroh, so that a phone can find this computer: that service gets the URL of your relay, and it sees the IP address of this computer and when remote access is on." The computer publishes only its relay URL there, not its IP addresses.

The company supports only its newest release of iroh. A phone app that you do not update can stop working when the company ends the support of its version. Update the phone app with each new version of the desktop app.

## Updates and remote access {#updates}

The app updates only after a click at the computer: a phone cannot start an update. While remote access is on, the update dialog has no **Restart when they finish**, so the app never restarts with nobody at the computer. The dialog says: "Remote access is on. After the restart, this computer can show a question, and the phone waits until someone answers it."

**macOS can ask again after an update.** An ad-hoc signature changes with each build. From version 0.2.0, a release has the signature of the release certificate of this repository, which stays the same from one release to the next ([Folder access](../install#folder-access)). After an update of an app with an ad-hoc signature, macOS can treat the new version as another program and ask for your password at the computer before the app can read the key of remote access. On macOS with the ad-hoc signature, the dialog says in place of the sentence above: "Remote access is on. After the restart, the phone cannot connect until somebody types the password at this computer." Until somebody answers at the computer, the phone cannot connect. After 2 minutes with no answer the phone adds: "After an update of the app, the computer can wait for a person to type the password at the computer." macOS can also ask again for access to your folders ([Folder access](../install#folder-access)).

When the minor version changes (for example 0.2.4 to 0.3.0), update the phone app too: a phone and a computer connect only with the same major and minor version.

## Turn it off {#turn-off}

Turn off the switch, or choose **Turn off remote access** in the tray. The computer closes the connection of each phone at once, and no relay, lookup or socket of remote access stays open. **Start at login** turns off too. A paired phone can also turn remote access off, but only a person at the computer can turn it on again.

"Turn off" keeps each pairing: when you turn remote access on again, each paired phone can connect again. To end the pairing of a lost phone, see [If you lose your phone](./phone#lost-phone).

At each start of the app with remote access on, a notification of your system says how many phones are paired and which one is the newest. Your notification switches do not turn it off. The first connection of each new phone also shows a notification on the computer.
