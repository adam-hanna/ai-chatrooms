// The room in front on a phone (docs/design-phone.md, section 6.3; phone
// issue 4.1, review of PR #626, P2-A). The shared phone layout of `App.tsx`
// says which room it shows; the shell of the phone app gives the function
// and tells the computer. The desktop gives no function, so nothing happens
// there.

import { createContext } from "react";

/** Says the room that shows (its ID and name), or `null` when no room shows. */
export type TellRoomInFront = (room: string | null, roomName: string | null) => void;

export const RoomInFrontContext = createContext<TellRoomInFront | null>(null);
