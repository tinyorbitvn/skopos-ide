import { useEffect } from "react";
import { Sparkles } from "../../design/icons";
import type { ObjectRef } from "../../ipc/generated/ObjectRef";
import { useAgentChat } from "../../stores/agentChat";
import type { ObjectActionItem } from "../resources/objectActions";

/**
 * The drawer's `Ask the agent about this <Kind>` (spec §3.1). While the drawer shows the
 * object it is also the palette's object, unless `attach` is false: a second bar in the same
 * drawer, such as the resource map's, offers the item without taking the drawer's place.
 */
export function useAskAgentItem(
  object: ObjectRef | null,
  attach = true,
): ObjectActionItem | null {
  const key = object ? JSON.stringify(object) : null;
  // biome-ignore lint/correctness/useExhaustiveDependencies: `key` stands for `object`.
  useEffect(() => {
    if (object === null || !attach) return;
    useAgentChat.getState().setDrawerObject(object);
    return () => {
      const shown = useAgentChat.getState().drawerObject;
      if (shown && JSON.stringify(shown) === key) {
        useAgentChat.getState().setDrawerObject(null);
      }
    };
  }, [key, attach]);
  if (object === null) return null;
  return {
    id: "agent-ask",
    label: `Ask the agent about this ${object.kind}`,
    icon: Sparkles,
    danger: false,
    disabled: false,
    top: false,
    run: () => void useAgentChat.getState().askAbout(object),
  };
}
