// The shell of the phone app (docs/design-phone.md, sections 8, 12, 16 and 17;
// phone issue 4.1): from the first start to a room. It shows the screens that
// only the phone has (the lock, a key that does not read, the list of
// computers, pairing, "Connecting") and, when the open computer answered, the
// app with the line of a lost connection and the notices of the phone.
//
// The UI holds no source of truth: each screen comes from `phone_state` and
// the events of the phone Rust. The rules of PR #609 for this issue:
//
// - The listeners exist before the first read of `phone_state`: after "Start
//   again on this phone" the phone Rust loads the page again and does not
//   wait for it (point 2).
// - At `phone://locked`, and at the answer "The app is locked" of any command,
//   the app goes: each page of the computer unmounts (also the pages under
//   the top page of the back stack), the notices go, and the cache of message
//   texts empties. The lock screen is not an overlay (points 2 and 3).
// - `phone://cover` puts a plain cover over each screen (point 1).
// - A read that started before a lock or an unlock gives nothing: each read
//   has the number of the lock state that it started in.

import { Fragment, type JSX, useCallback, useEffect, useRef, useState } from "react";
import { App } from "../../App";
import type { LinkState } from "../../bindings/LinkState";
import { EVENTS } from "../../core/events";
import { ActionsOffContext, LinkDownContext } from "../../features/actionsOff/actionsOff";
import { clearParseCache } from "../../features/markdown/runner";
import { RoomInFrontContext } from "../../state/roomInFront";
import { SheetAnnouncer } from "./announcer";
import { errorKind, errorMessage, PhoneShellContext } from "./context";
import { useActionsOffState } from "./noConnection";
import { type PhoneApi, phoneApi } from "./phoneApi";
import {
  ComputersScreen,
  ConnectingScreen,
  Cover,
  KeyProblemScreen,
  LockScreen,
  NoConnectionLine,
  PairingScreen,
  type PairingStep,
  ReadFailedScreen,
  StartingScreen,
  useLinkMemory,
} from "./screens";
import {
  isRemovalProblem,
  NOT_TOLD_TEXT,
  type NoticePart,
  noticeParts,
  PAIRING_STOPPED,
  READ_FAILED_START,
  RESTARTED_TEXT,
  shownInApp,
} from "./texts";
import { PHONE_EVENTS, type PhoneNotice, type PhoneView } from "./types";

/** One notice of the phone in the app. */
type ShownNotice = { id: number; parts: NoticePart[]; problem: boolean };

export type PhoneShellProps = {
  api?: PhoneApi;
  /** The app of the computer. The tests give a double. */
  renderApp?: () => JSX.Element;
};

/**
 * The view of a locked app: the lock only, as `Phone::locked_view` gives it
 * (design 16.1). It keeps what the lock screen and "Start again" need and
 * what tells nothing of a computer: the status of the screen lock, the build
 * facts and the version. No computer, no key, no link, no settings.
 */
export function lockedView(view: PhoneView): PhoneView {
  return {
    ...view,
    locked: true,
    shortKey: null,
    keyProblem: null,
    listProblem: null,
    settingsProblem: null,
    computers: [],
    open: null,
    link: null,
    pairing: null,
    settings: null,
  };
}

function isLinkState(value: unknown): value is LinkState {
  return (
    typeof value === "object" &&
    value !== null &&
    typeof (value as { kind?: unknown }).kind === "string"
  );
}

function readNotice(value: unknown): PhoneNotice | null {
  if (typeof value !== "object" || value === null) return null;
  const raw = value as Record<string, unknown>;
  if (typeof raw.kind !== "string") return null;
  return {
    kind: raw.kind,
    roomId: typeof raw.roomId === "string" ? raw.roomId : null,
    roomName: typeof raw.roomName === "string" ? raw.roomName : "",
    memberName: typeof raw.memberName === "string" ? raw.memberName : null,
    count: typeof raw.count === "number" ? raw.count : 1,
  };
}

export function PhoneShell(props: PhoneShellProps): JSX.Element {
  const api = props.api ?? phoneApi;
  const renderApp = props.renderApp ?? (() => <App />);
  const [view, setView] = useState<PhoneView | null>(null);
  const [readError, setReadError] = useState<string | null>(null);
  const [cover, setCover] = useState(false);
  const [notices, setNotices] = useState<ShownNotice[]>([]);
  const [choosing, setChoosing] = useState(false);
  const [pairing, setPairing] = useState<PairingStep | null>(null);
  const [connectedOnce, setConnectedOnce] = useState<string | null>(null);
  const [flash, setFlash] = useState<string | null>(null);
  // The part that holds each notice: the live region reads it (issue #616).
  const shellRoot = useRef<HTMLDivElement>(null);
  // The number of the lock state: a lock and an unlock change it. A read
  // that started at another number gives nothing.
  const generation = useRef(0);
  const nextNotice = useRef(0);
  // The pairing step, for the answers of the phone Rust that come later.
  const pairingNow = useRef<PairingStep | null>(null);
  pairingNow.current = pairing;
  // The number of the last pairing (a scan or a text). An answer of an older
  // one changes nothing.
  const attempt = useRef(0);
  // The room that the app says it shows (`RoomInFrontContext`), and the last
  // interest that went to the phone Rust (`undefined`: none yet, or say it
  // again). A ref: the effect of the app runs before the effect of the shell
  // in the same commit, so the shell reads the room of this commit.
  const reported = useRef<{ room: string; name: string | null } | null>(null);
  const [told, setTold] = useState(0);
  const [resend, setResend] = useState(0);
  const lastSent = useRef<string | null | undefined>(undefined);
  const tellRoomInFront = useCallback((room: string | null, name: string | null) => {
    reported.current = room === null ? null : { room, name };
    setTold((value) => value + 1);
  }, []);

  const read = useCallback(() => {
    const at = generation.current;
    api.state().then(
      (next) => {
        if (generation.current !== at) return;
        setReadError(null);
        setView(next);
      },
      (reason: unknown) => {
        if (generation.current !== at) return;
        setReadError(`${READ_FAILED_START} ${errorMessage(reason)}`);
      },
    );
  }, [api]);

  /** The app locked: each state of the computer goes from memory (point 2). */
  const locked = useCallback(() => {
    generation.current += 1;
    setView((current) => (current === null ? current : lockedView(current)));
    setNotices([]);
    setChoosing(false);
    attempt.current += 1;
    pairingNow.current = null;
    setPairing(null);
    setConnectedOnce(null);
    setFlash(null);
    // The lock ends the interest (the phone Rust forgets the room too):
    // after the unlock the shell says the room again from nothing.
    reported.current = null;
    lastSent.current = undefined;
    clearParseCache();
    read();
  }, [read]);

  const addNotice = useCallback((parts: NoticePart[], problem: boolean) => {
    nextNotice.current += 1;
    const id = nextNotice.current;
    setNotices((current) => [...current, { id, parts, problem }]);
  }, []);

  // The listeners first, then the first read (point 2).
  useEffect(() => {
    let stopped = false;
    const stops: (() => void)[] = [api.onLockedAnswer(locked)];
    const handlers: [string, (payload: unknown) => void][] = [
      [PHONE_EVENTS.cover, (payload) => setCover((payload as { cover?: unknown })?.cover === true)],
      [PHONE_EVENTS.locked, () => locked()],
      [
        PHONE_EVENTS.unlocked,
        () => {
          generation.current += 1;
          read();
        },
      ],
      [
        PHONE_EVENTS.link,
        (payload) => {
          if (!isLinkState(payload)) return;
          setView((current) =>
            current === null || current.locked ? current : { ...current, link: payload },
          );
        },
      ],
      [PHONE_EVENTS.computers, () => read()],
      [
        PHONE_EVENTS.notice,
        (payload) => {
          const notice = readNotice(payload);
          if (notice !== null && shownInApp(notice.kind)) {
            addNotice(noticeParts(notice), isRemovalProblem(notice.kind));
          }
        },
      ],
      [PHONE_EVENTS.restarted, () => addNotice([RESTARTED_TEXT], true)],
      // After a resync the shell says its interest again. The client also
      // says the last one after each Welcome (phone design 6.3).
      [
        EVENTS.coreResync,
        () => {
          lastSent.current = undefined;
          setResend((value) => value + 1);
        },
      ],
    ];
    Promise.all(handlers.map(([event, handler]) => api.listen(event, handler))).then(
      (unlisten) => {
        if (stopped) {
          for (const stop of unlisten) stop();
          return;
        }
        stops.push(...unlisten);
        read();
      },
      (reason: unknown) => {
        if (!stopped) setReadError(`${READ_FAILED_START} ${errorMessage(reason)}`);
      },
    );
    return () => {
      stopped = true;
      for (const stop of stops) stop();
    };
  }, [api, locked, read, addNotice]);

  // The open computer answered once: the app shows from now on, also while
  // the link tries again (design 12).
  const open = view?.open ?? null;
  const memory = useLinkMemory(view !== null && !view.locked ? view.link : null, open);
  const connectedNow = view !== null && !view.locked && view.link?.kind === "connected";
  useEffect(() => {
    if (connectedNow && open !== null) setConnectedOnce(open);
  }, [connectedNow, open]);
  // Design 12 (issue #632): each action of the app is off with no connection.
  const appCanShow =
    view !== null &&
    !view.locked &&
    view.keyProblem === null &&
    pairing === null &&
    !choosing &&
    view.open !== null &&
    (connectedOnce === view.open || view.link?.kind === "connected");
  const actionsOff = useActionsOffState(
    view !== null && !view.locked ? view.link : null,
    appCanShow,
  );
  // With no delay: a write that asks for a proof first checks it (P3-3).
  const linkDown = appCanShow && view?.link?.kind !== "connected";

  const startedAgain = useCallback(() => {
    attempt.current += 1;
    pairingNow.current = null;
    setChoosing(false);
    setPairing(null);
    setConnectedOnce(null);
    setFlash(null);
    setNotices([]);
    read();
  }, [read]);

  function setStep(step: PairingStep | null): void {
    pairingNow.current = step;
    setPairing(step);
  }

  function beginPairing(text: string): void {
    attempt.current += 1;
    const mine = attempt.current;
    setStep({ step: "beginning" });
    api.pairBegin(text).then(
      (digits) => {
        if (attempt.current !== mine || pairingNow.current?.step !== "beginning") {
          // The user left the pairing while the phone connected.
          void api.pairCancel().catch(() => undefined);
          return;
        }
        setStep({ step: "digits", view: digits });
        finishPairing(mine);
      },
      (reason: unknown) => {
        if (attempt.current !== mine || pairingNow.current?.step !== "beginning") return;
        setStep({ step: "enter", error: errorMessage(reason) });
      },
    );
  }

  /**
   * Waits for the answer at the computer. The answer can come after "Back"
   * closed the page (point 12): then "pairing stopped" still shows its
   * sentence, and a computer that the phone saved shows in the list.
   */
  function finishPairing(mine: number): void {
    api.pairFinish().then(
      () => {
        if (attempt.current !== mine) return;
        setStep(null);
        setChoosing(false);
        setFlash(null);
        read();
      },
      (reason: unknown) => {
        if (attempt.current !== mine) return;
        const now = pairingNow.current;
        if (now === null || now.step === "stopping" || errorKind(reason) === PAIRING_STOPPED) {
          setStep(null);
          setFlash(errorMessage(reason));
          read();
          return;
        }
        setStep({ step: "enter", error: errorMessage(reason) });
      },
    );
  }

  function scan(): void {
    attempt.current += 1;
    const mine = attempt.current;
    setStep({ step: "scanning" });
    api.scan().then(
      (text) => {
        if (attempt.current !== mine || pairingNow.current?.step !== "scanning") return;
        beginPairing(text);
      },
      (reason: unknown) => {
        if (attempt.current !== mine || pairingNow.current?.step !== "scanning") return;
        setStep({ step: "enter", error: errorMessage(reason) });
      },
    );
  }

  /** Back on the pairing page. `false` while the phone stops a pairing that waits (point 11). */
  function pairingBack(): boolean {
    const now = pairingNow.current;
    if (now === null) return true;
    if (now.step === "stopping") return false;
    if (now.step === "digits") {
      setStep({ step: "stopping" });
      // The busy state ends when the command answers: the answer of
      // `phone_pair_finish` (point 12) or of `phone_pair_cancel`.
      api.pairCancel().then(
        () => {
          // The busy state ends here at the latest. The answer of
          // `phone_pair_finish` can come later and says what happened.
          if (pairingNow.current?.step === "stopping") {
            setStep(null);
            read();
          }
        },
        (reason: unknown) => {
          if (pairingNow.current?.step === "stopping") {
            setStep(null);
            setFlash(errorMessage(reason));
          }
        },
      );
      return false;
    }
    setStep(null);
    return true;
  }

  const shell =
    view === null ? null : { view, api, refresh: read, chooseComputer: () => setChoosing(true) };

  let screen: JSX.Element;
  let appShown = false;
  if (view === null) {
    screen =
      readError !== null ? (
        <ReadFailedScreen
          text={readError}
          onRetry={() => {
            setReadError(null);
            read();
          }}
        />
      ) : (
        <StartingScreen />
      );
  } else if (view.locked) {
    screen = <LockScreen api={api} onUnlocked={read} onStartedAgain={startedAgain} />;
  } else if (view.keyProblem !== null) {
    screen = <KeyProblemScreen text={view.keyProblem} api={api} onStartedAgain={startedAgain} />;
  } else if (pairing !== null) {
    screen = (
      <PairingScreen
        step={pairing}
        canScan={view.canScan}
        onScan={scan}
        onBegin={beginPairing}
        onBack={pairingBack}
      />
    );
  } else if (choosing || view.open === null) {
    screen = (
      <ComputersScreen
        api={api}
        computers={view.computers}
        listProblem={view.listProblem}
        flash={flash}
        onBack={view.open !== null ? () => setChoosing(false) : null}
        onOpened={() => {
          setChoosing(false);
          setFlash(null);
          read();
        }}
        onPair={() => {
          setFlash(null);
          setStep({ step: "enter", error: null });
        }}
        onRemoved={(removed) => {
          setFlash(removed.toldTheComputer ? null : NOT_TOLD_TEXT);
          read();
        }}
      />
    );
  } else if (connectedOnce !== view.open && view.link?.kind !== "connected") {
    const computer = view.computers.find((item) => item.key === view.open);
    screen = (
      <ConnectingScreen
        api={api}
        computer={computer?.called ?? "the computer"}
        link={view.link}
        memory={memory}
        onChoose={() => setChoosing(true)}
      />
    );
  } else {
    appShown = true;
    screen = (
      <>
        <NoConnectionLine
          api={api}
          link={view.link}
          memory={memory}
          onChoose={() => setChoosing(true)}
        />
        <div className="phone-shell-app">
          <ActionsOffContext.Provider value={actionsOff}>
            <LinkDownContext.Provider value={linkDown}>
              <RoomInFrontContext.Provider value={tellRoomInFront}>
                {renderApp()}
              </RoomInFrontContext.Provider>
            </LinkDownContext.Provider>
          </ActionsOffContext.Provider>
        </div>
      </>
    );
  }

  const unlocked = view !== null && !view.locked;
  // The room in front: only while the app shows. The lock screen, the list
  // of computers, pairing and "Connecting" show no room. When the app goes
  // from the screen its room goes too; when it shows again, it says its room.
  useEffect(() => {
    void told;
    void resend;
    if (!appShown) reported.current = null;
    if (!unlocked) return;
    const room = reported.current;
    const key = room === null ? null : `${room.room}\n${room.name ?? ""}`;
    if (lastSent.current === key) return;
    lastSent.current = key;
    api.interest(room?.room ?? null, room?.name ?? null).catch(() => {
      // A refusal (locked, or no link yet): say it at the next chance.
      if (lastSent.current === key) lastSent.current = undefined;
    });
  }, [api, unlocked, appShown, told, resend]);

  return (
    <PhoneShellContext.Provider value={shell}>
      <div
        ref={shellRoot}
        className={appShown ? "phone-shell phone-shell-with-app" : "phone-shell"}
        inert={cover}
        aria-hidden={cover ? true : undefined}
      >
        {unlocked && notices.length > 0 && (
          <div className="phone-shell-notices">
            {notices.map((notice) => (
              <div
                key={notice.id}
                className={notice.problem ? "notice notice-error" : "notice"}
                role={notice.problem ? "alert" : "status"}
              >
                <span>
                  {notice.parts.map((part, index) =>
                    typeof part === "string" ? (
                      // The parts of one notice do not change: the place is a stable key.
                      // biome-ignore lint/suspicious/noArrayIndexKey: the parts never move.
                      <Fragment key={index}>{part}</Fragment>
                    ) : (
                      // biome-ignore lint/suspicious/noArrayIndexKey: the parts never move.
                      <Fragment key={index}>
                        "<bdi>{part.name}</bdi>"
                      </Fragment>
                    ),
                  )}
                </span>{" "}
                <button
                  type="button"
                  onClick={() =>
                    setNotices((current) => current.filter((item) => item.id !== notice.id))
                  }
                >
                  OK
                </button>
              </div>
            ))}
          </div>
        )}
        {screen}
      </div>
      {cover && <Cover />}
      <SheetAnnouncer root={shellRoot} cover={cover || view?.locked === true} />
    </PhoneShellContext.Provider>
  );
}
