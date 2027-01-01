# The phone app

From version 0.2.0, AI Chatrooms has a phone app for Android and for the iPhone. It is a second screen of the desktop app: you read and control your rooms from the phone, on the network of the computer or through the internet. The agents still run on your computer. The phone stores no room, no message and no transcript: it shows what the computer sends.

- The phone app needs [remote access](./remote-access) on the computer. The computer must be on and awake, and the desktop app must run.
- The iPhone app is **experimental**. It has no signature: you sign it yourself with your Apple ID.
- **On 31 December 2026, no part of the phone app had run on a real phone, on mobile data or through a public relay.** Until that day, the tests ran only on computers: the screens in tests and in a headless browser with a fake computer, the Rust code of the phone with a mock computer, and debug builds of the app with the mock computer on an Android emulator and an iPhone simulator. Expect faults, and [report them](../reference/limits-and-troubleshooting#report-a-problem).

## Install on Android {#android}

The release has one file for Android phones with an arm64 processor: `AI-Chatrooms_<version>_android-arm64.apk`. The app needs Android 7.0 or later. It is not in a store.

1. Download the `.apk` and `SHA256SUMS` from the [Releases page](https://github.com/adam-hanna/ai-chatrooms/releases). Check the file as in [Check a download](../install#verify). A release with no signed `.apk` says so in its notes.
2. Install it on the phone. Either open the file on the phone and let Android install an app from this source, or connect the phone to a computer with USB debugging on and run `adb install AI-Chatrooms_<version>_android-arm64.apk`.
3. For a new version, install the new `.apk` over the old one. Android refuses an `.apk` with another signature: for an `.apk` that you built and signed yourself, remove the app first, then pair again.

Google starts to ask for a registered developer for each app on certified Android phones: in some countries now, and "in 2027 and beyond" in all countries. The app is not registered. Where this applies, Android can refuse the install, or ask for a longer way.

## Install on the iPhone (experimental) {#iphone}

The release has an `.ipa` with no signature: `AI-Chatrooms_<version>_ios-unsigned.ipa`. The app needs iOS 15 or later. You sign it with a signing tool, for example AltStore or Sideloadly, on a Mac or a Windows computer, with your own Apple ID.

- **The signing tool gets your Apple ID login and the app.** Use a tool that you trust.
- **With a free Apple ID, a signature lasts 7 days.** Then sign the app again with the computer. AltStore can sign again from the phone only while its helper program (AltServer) runs on a computer on the same Wi-Fi. So a trip of more than 7 days ends the use of the app until you are back.
- A free Apple ID can have 3 such apps on a device (AltStore counts as one), and 10 app identifiers in 7 days.
- **Developer Mode.** iOS 16 and later need Developer Mode on the phone for such an app: Settings, Privacy & Security, Developer Mode. This comes from general knowledge: the authors did not find the text of Apple for this case.
- **Local Network.** At the first start the phone asks for "Local Network" access. Without it, a direct connection on Wi-Fi does not work, and the relay works.
- The pairing should stay when the same Apple ID signs the app again. This is not verified yet.

## Build the app yourself {#build}

You can build the `.apk` and the `.ipa` from the source. The developer guide [`docs/phone.md`](https://github.com/adam-hanna/ai-chatrooms/blob/main/docs/phone.md#build-and-install-from-source) gives the commands.

## Pair a phone {#pair}

Only the computer can let a phone in. Do these steps at the computer, with the phone next to you.

1. Read [Before you turn it on](./remote-access#before). Set a screen lock on the phone. At the computer, open **Settings**, group **Remote access**, and turn it on ([Turn it on](./remote-access#turn-on)).
2. Select **Pair a phone**. The page shows a QR code. "This text is like a password for 5 minutes." A code is good for 5 minutes and for one try. **Show as text** shows the same code as text. The app has no Copy button, because other programs, also agents, can read the clipboard.
3. On the phone, open the app and select **Pair a computer**. Then scan the code, or type it.
   - **Scan:** select **Scan the code**, allow the camera the first time, and point the camera at the QR code. The camera image stays on the phone. On Android, the app reads the QR code with the open-source decoder ZXing. The scan needs no Google Play services and sends no data to Google. A scan ends after 2 minutes, and when the app goes to the background. Then the phone says "No code was read. Type the code that the computer shows." On the iPhone, after you answer the camera question, the scan waits up to 3 seconds until the app is active again; if it is not, the phone says the same. Then scan again, or type the code. A QR code that is not a pairing code shows "This is not a pairing code of AI Chatrooms."
   - **Type:** at the computer, select **Show as text**. On the phone, type or paste the text into "The text that the computer shows", then select **Pair**. The text has about 150 characters or more: it starts with `aichatrooms-pair:1?id=`, then two groups of 64 characters (the digits 0 to 9 and the letters a to f), then the relay and the name of the computer. Type it within the 5 minutes. A wrong text uses up the one try: then make a new code at the computer. A phone with no camera, or a phone where you do not allow the camera, can pair with the text of the code.
4. The phone shows a number with six digits, and the computer shows a question with the name of the phone and a number: "Allow only when your phone shows the same number. If your phone shows an error or no number, choose Do not allow."
5. Select **Allow** only when the two numbers are the same. Close the question or select **Do not allow** for each question that you did not expect. Do not press Return in this question: on macOS, Return can choose **Allow**.

The phone then shows the rooms of the computer. One phone can pair with more than one computer, and the list **Computers** of the phone shows each one. A computer holds at most 8 phones.

When a pairing fails, the phone says why, for example "The code ended. Make a new code at the computer." or "Another device used this code. Choose 'Do not allow' at the computer." Make a new code at the computer, and pair again.

## Use the app {#use}

The phone shows the same parts as the desktop app, one page at a time: the list of rooms, a room with Chat, Agents and Members, the approvals, the New room wizard, the templates and the settings. A message that you send from the phone is a message of the human, as at the computer.

- **A long tool result** in the view "Agents" loads only when you tap it, to save mobile data.
- **The New room wizard** has a folder browser: folders only, in your home folder and in the folders of your rooms. It does not show hidden folders, so it does not reach iCloud Drive or other cloud folders in `~/Library` on macOS. Make a room in such a folder at the computer; after that, the phone can open the folder of that room. When macOS asks at the computer for access to a folder, the phone says that the computer asks for permission: answer there, or choose another folder.
- **Only at the computer:** pairing, turning remote access on, the settings of remote access, updates, the export, the choice of a CLI file and the data folder. In remote access, a phone can only take rights away: remove itself or another phone, and turn remote access off.
- **When two screens change the same value**, the last change wins, and the other screen shows the new value. A form that you changed keeps your text and says "This changed while this form was open."
- **The connection.** The phone connects directly when it can, else through a relay ([Relays](./remote-access#relays)). While it connects, the phone shows **Connecting**, with **Try again now** and **Choose another computer**. With no connection, the line at the top of the phone says why, for example "No connection. Trying again…", and the phone shows the last state that it read.
- **With no connection, each action that changes something is off**, with the sentence "Off while the phone has no connection to the computer." You can still read, go back, and edit the text of the composer. When the phone does not know if an action was done, it says "It is not known if this action was done. Look before you try again."
- **A message that waits for an answer.** After a break of the connection, the phone sends the message again, and the computer posts it at most once. Send stays off until the computer answers, and Back works while the phone waits.
- **The same phone on two devices.** When a newer connection with the key of this phone opens (for example a copy of the phone on another device), the computer closes the older one. That device shows "A newer connection of this phone to the computer is open." and stops trying until you select **Try again now**.
- **The keyboard on Android.** With the keyboard open, the text field and Send stay in view. The count of the requests moves to the bar of all rooms. While the text field has the focus, the facts of the room, the buttons Chat, Agents and Members, and the Filters row (while no filter is on) go away. They come back when the focus leaves the field. The app also stays out from under the status bar and the navigation bar of the phone.

## The lock and the confirmation {#lock}

The phone uses its own screen lock: your face, your fingerprint or the code of the phone.

- **The app lock** is on by default. On a phone with a screen lock, the app starts locked. It locks again after 5 minutes away: also when the phone slept in that time, and also when somebody set the clock of the phone back. While it is locked, it says: "Unlock it with the screen lock of the phone: your face, your fingerprint or the code. The app shows nothing of your computer while it is locked." To turn the lock off in **This phone**, the phone asks for its screen lock first.
- **Risky actions** ask for the screen lock each time, before the phone sends them: Full auto for a new or changed agent (also as a default), the switch "Full auto for every agent" when it goes on, "Always allow", the trust of a repository, "Use my API key", the delete of a room or a worktree, "Remove another phone" and "Turn off remote access". The question of the phone names the action, the room and the agent. For "Always allow" it shows the words of the rule.
- **The exact rule of "Always allow"** for a whole command, and a rule with more than 160 characters, are refused on the phone: "The phone cannot show what this action does, so it does not send it. Do it at the computer."
- **"Remove another phone"** names the phone by its short key in the question of the phone: "Remove the phone with the short key "…" from "…"" with the short key that you typed and the name of the computer. The short key of each phone is in the list **Paired phones** at the computer ("Key …"), and **This phone** shows the short key of the phone itself. For a short key that is not 8 characters of 0 to 9 and a to f, the field says "A short key has 8 characters: the digits 0 to 9 and the letters a to f.", and **Remove the phone** stays off. For the short key of the phone itself, it says "This is the short key of this phone. To remove this phone, use Remove this computer."
- **A phone with no screen lock** cannot do a risky action: "This phone has no screen lock, so the app cannot ask for your confirmation. Set a PIN or a screen lock on the phone first." Its app lock then opens with one tap. Set a screen lock on the phone.

The confirmation protects a phone that somebody else holds while it is open. A paired phone has the rights of your user account on the computer, because it can start an agent on Full auto.

## Notifications {#notifications}

The phone shows a notification for the same events as the computer: an agent needs approval, an agent stops with an error, a message waits for your decision, a room is quiet, an agent now uses your API key. It also tells you when a new phone connects to the computer.

- "You get notifications only while the app runs. iPhone stops the app a short time after you leave it. Android can stop it too." There is no push server.
- The phone asks for the permission to show notifications after an unlock, after a pairing, and at a start when the app is not locked. Without the permission, the phone shows no notification.
- By default a notification says only what happened, for example "An approval waits", with no room and no agent name, because other people can see a locked phone. The switch **Show room and agent names** in **This phone** adds the names. This switch turns on with no question of the screen lock.
- The phone has its own switch for each kind. "The switches of the computer also apply: the phone can only turn off a notice that the computer sends, never turn on one that the computer turned off."
- The phone shows no notification for the room that is open on its screen.

## This phone {#this-phone}

On the phone, **Settings** has the group **This phone**:

- **Computer**: **Remove this computer…** removes the computer from the phone and tells the computer to remove the phone. With no connection the computer still lists the phone: remove it there.
- **App lock**: **Lock the app after 5 minutes in the background**, and **Lock now**.
- **Notifications**: see [Notifications](#notifications).
- **Remove another phone**: the short key of this phone, and a field for the short key of another phone (below).
- **Remote access**: **Turn off remote access…**. "Turn off remote access on the computer? Each phone loses its connection. Only a person at the computer can turn it on again."
- **About**: the version of the phone app, **Third-party notices** (the licence notices of the code of other projects in the app; see [Third-party notices](../reference/settings#third-party-notices)), and **Show the log**. When the computer has a newer version, it also says "A newer phone app exists."
- **Start again**: **Start again on this phone**. "This removes the key of this phone, its list of computers and its settings. Then pair each computer again. The computers still list this phone: remove it there." It works also while the app is locked.

## If you lose your phone {#lost-phone}

"If you lose your phone, remove it at the computer as soon as you can. From the phone app you cannot let a phone in, only remove one."

- **While remote access is off, no phone can connect.** But **Turn off** keeps each pairing, also from a phone: when you turn remote access on again, the lost phone can connect again.
- **Remove only the lost phone, at the computer.** Open Settings, group **Remote access**. If the list **Paired phones** shows the lost phone, select **Remove** next to it now. This works also while remote access is off, so do not turn remote access on for it. After a start of the app with remote access off, the list is empty (issue #636): then turn remote access on, and at once select **Remove** next to the lost phone. Until your click, the lost phone can connect. After the click, its connection ends at once.
- **Remove each phone, at the computer.** Select **Reset remote access…** in Settings, group **Remote access**. It works while remote access is off, and it does not turn remote access on. Your computer asks first: "The app makes a new key and forgets each paired phone. Each phone must pair again." Reset also turns remote access and **Start at login** off, and sets **Keep the computer awake** and **Own relay** back to their defaults ("While agents work", no own relay). Then pair your other phones again.
- **From a second paired phone, while remote access is on.** **This phone**, **Remove another phone**. Type the short key of the lost phone: 8 characters, the digits 0 to 9 and the letters a to f. The computer shows the short key of each phone in its list ("Key …"), and **This phone** shows the short key of the phone itself. Write down the short key of each phone before you need it. The phone then says "The request went to the computer. While the phone is connected, a notice shows the result." If no notice comes, the phone may not be removed: check the list at the computer, and remove the phone there. The second phone can also turn remote access off, but that keeps the pairing of the lost phone.

With only one phone, you can do nothing until you are at the computer. Until then the lost phone keeps its access, behind the screen lock of the phone and the app lock. On a phone with no screen lock, the app lock opens with one tap. A person who holds such a phone can then do each action that does not ask for the screen lock: for example, send a message to an agent that already runs on Full auto, or answer an approval with **Allow once**. So set a screen lock on the phone before you pair it.

## Limits {#limits}

- On 31 December 2026, no part of the phone app had run on a real phone, on mobile data or through a public relay.
- The phone works only while the computer is on and awake and the desktop app runs. A laptop sleeps when it is closed.
- The iPhone app is experimental: it has no signature, a free Apple ID signature lasts 7 days, and nobody checked yet that the app switcher of iOS hides the screen of a locked app. Its list of computers is not left out of the iCloud backup. The list holds the address of each computer in the app, and a device that knows this address can find the IP addresses of the computer while remote access is on.
- Notifications come only while the app runs.
- On Android, some changes of the system settings (for example the font size, the display size or the navigation mode) and a stop of the app in the background load the page of the app again. The app then shows the list of rooms: the open room, the text in the composer, the text of a message that waits for its answer, and a form that is not complete go. Everything on the computer stays (issue #645).
- On Android with the phone on its side and the keyboard open, the text field can be partly under the keyboard. Scroll, or close the keyboard, to reach Send.
- A large correction of the clock of the phone by the network while the app is away can lock the app before the 5 minutes end.
- After a question of the screen lock, the app ends the time away with no check that the question caused it (issue #649). The question needs your screen lock, so the owner of the phone was at the phone.
- In one run of the desktop app, the computer takes at most 512 risky actions from each phone. After that, it refuses each risky action of that phone until the desktop app starts again. A refused action in the app shows "This request ID was used before." A refused "Remove another phone" or "Turn off remote access" shows only that the request went to the computer, and then no notice comes and nothing changes. Then do the step at the computer, or quit and start the desktop app again.
- In a rare case, the phone shows a lost connection and connects again where the computer gave a reason, for example that it removed the phone or that remote access is off (issue #648). The next connection then shows the true state.
- A phone and a computer connect only with the same major and minor version of the app. Update the phone app when you update the desktop app to a new minor version.
- [Remote access](./remote-access) gives the limits of the relays and the questions of macOS after an update.
