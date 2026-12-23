# Key, microphone and typing: status

Newest first. The dictation helper's three jobs on the person's computer (`crates/senses`).

## 2026-12-23 · The library, and a program to try it with

**Built:**

- **`Key`:** `listen("alt+space")` gives one `Down` and one `Up` for each press, however long it is held. It uses the system's registered keys, which need no permission. A chord without Option, Control or Command is refused, and so is one another app holds.
- **`Mic`:** opens the system's chosen microphone, mixes it to one channel, filters and resamples it to 16 kHz, and gives frames of 320 samples with a level from 0 to 100. It is open only between `open` and dropping the stream. Without permission `open` says so, because the system itself would only give silence. A minute of sound may wait; past that the oldest goes and is counted. A microphone that changes its format while open (a wireless headset does) is opened again and the recording goes on; one that is unplugged ends it with `mic.lost`, after the frames already heard.
- **`TextOut`:** pastes at the cursor. It refuses password fields, the system's settings and security prompts, and password managers; it looks at the cursor again before it touches the clipboard and once more before it pastes, and refuses if the place changed. The paste goes to that app's process only. The text is marked as passing and private, and stays on this computer. The clipboard comes back after half a second unless someone else changed it, and two dictations in a row give back the first one. Return is never sent. `copy` leaves the text for the person when pasting was refused.
- **Refusals have codes** (`SenseError::code`): `typing.secure_field`, `typing.protected_app`, `typing.moved`, `typing.not_allowed`, `mic.not_allowed` and so on.

**Decided here:**

- With the clipboard closed to this program, nothing is typed (`typing.clipboard_not_allowed`): the person's clipboard could not be given back.
- What is given back stays on this computer, even if it could be pasted on the person's other devices before. Nobody can tell whether it was meant to.
- When an app does not clearly name a text field, a password is assumed while any app takes keys as for a password.
- An app that names neither its window nor its field gets no text (`typing.unknown_place`): a move could not be noticed. One that names only its window gets it, and a move between its fields is not noticed.
- Password managers are listed by the hash of their identifier, so no other product is named.

**How it was checked:** on Linux, the rules run against stand-ins: the clipboard and the refusals, the frames (pitch, loudness, sound too high, any split), the queue and the key's presses. The Mac code was compiled and linted for both kinds of Mac. **It has not been run on a Mac**, and its three clipboard tests run only there.

### To try on a real Mac

`cargo run -p senses --example check` in a terminal, then hold Option and Space in any app. The terminal is the program that needs the microphone and typing to be allowed.

1. Letting go is reported, and no space is typed.
2. "hello" arrives in a text editor, a mail app, a browser, a chat app and a terminal, and the clipboard comes back: text, a picture, files.
3. A password field and the system's settings are refused.
4. Changing the field or the app between letting go and pasting is refused, and staying put never is.
5. On a keyboard layout where "v" is another key, and on an Arabic one.
6. A wireless headset's microphone, and one unplugged while speaking.
7. The first frame within 100 ms of pressing.
8. macOS 27.3 and later: typing with and without the program added in the settings.
9. Whether the system asks the person before the clipboard is read.

### Not built yet

The helper program and its socket, the reason for the microphone in the app's bundle, other kinds of key, and setting text on the field itself.
