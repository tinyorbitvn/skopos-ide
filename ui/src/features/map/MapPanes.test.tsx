import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { MapPanes } from "./MapPanes";
import {
  goneText,
  limitNoteText,
  MapEmpty,
  MapError,
  MapLimitNote,
  MapLoading,
  MapNote,
  MapTooMany,
  noMatchText,
  TooManyChoices,
  tooManyDrawnText,
  tooManyFocusText,
} from "./MapStates";

const width = () =>
  Number.parseInt(
    (screen.getByText("details").parentElement as HTMLElement).style.width,
    10,
  );

describe("MapPanes", () => {
  it("shows no details pane without details", () => {
    render(<MapPanes canvas={<p>canvas</p>} details={null} />);
    expect(screen.getByText("canvas")).toBeTruthy();
    expect(screen.queryByTestId("map-details-resize")).toBeNull();
  });

  it("starts the details at 320px and keeps them between 260 and 520px", () => {
    render(<MapPanes canvas={<p>canvas</p>} details={<p>details</p>} />);
    expect(width()).toBe(320);
    const handle = screen.getByTestId("map-details-resize");
    expect(handle.getAttribute("aria-valuenow")).toBe("320");
    for (let i = 0; i < 20; i++)
      fireEvent.keyDown(handle, { key: "ArrowLeft" });
    expect(width()).toBe(520);
    for (let i = 0; i < 30; i++)
      fireEvent.keyDown(handle, { key: "ArrowRight" });
    expect(width()).toBe(260);
    fireEvent.pointerDown(handle, { button: 0, clientX: 700 });
    fireEvent.pointerMove(window, { clientX: 600 });
    fireEvent.pointerUp(window);
    expect(width()).toBe(360);
  });
});

describe("map states", () => {
  it("reads the spec's texts", () => {
    const retry = vi.fn();
    render(
      <>
        <MapLoading />
        <MapError message="discovery failed" onRetry={retry} />
        <MapEmpty text={goneText("Deployment", "web")} />
        <MapTooMany text={tooManyFocusText(1742, 2, "Deployment")} />
        <MapNote text={noMatchText(" zzz ")} />
      </>,
    );
    expect(screen.getByTestId("map-loading").textContent).toBe(
      "Reading resources…",
    );
    const error = screen.getByTestId("map-error");
    expect(error.getAttribute("role")).toBe("alert");
    expect(error.textContent).toBe(
      "The map could not be built: discovery failedRetry",
    );
    fireEvent.click(screen.getByTestId("map-retry"));
    expect(retry).toHaveBeenCalled();
    expect(screen.getByTestId("map-empty").textContent).toBe(
      "Deployment web no longer exists.",
    );
    const tooMany = screen.getByTestId("map-too-many");
    expect(
      screen.getByRole("heading", { name: "Too many resources to draw" }),
    ).toBeTruthy();
    expect(tooMany.textContent).toBe(
      "Too many resources to draw1,742 resources within 2 hops of this Deployment. The map draws up to 1,500 at once.",
    );
    expect(screen.getAllByTestId("map-note").map((n) => n.textContent)).toEqual(
      ["No resource matches “zzz”."],
    );
    expect(screen.getAllByRole("note")).toHaveLength(1);
  });

  it("says how far an object map over the cap reaches", () => {
    expect(tooManyFocusText(1501, 1, "Service")).toBe(
      "1,501 resources within 1 hop of this Service. The map draws up to 1,500 at once.",
    );
    expect(tooManyFocusText(2400, "all", "Deployment")).toBe(
      "2,400 resources connected to this Deployment. The map draws up to 1,500 at once.",
    );
    expect(tooManyDrawnText(1501)).toBe(
      "1,501 resources in the selected namespaces and kinds. The map draws up to 1,500 at once.",
    );
  });

  it("says how much of a large cluster the map shows", () => {
    expect(limitNoteText(4210, 1, 12)).toBe(
      "4,210 resources in this cluster, more than the map draws at once (1,500), so 1 of 12 namespaces is shown. Pick more in the namespace filter.",
    );
    expect(limitNoteText(1601, 2, 3)).toBe(
      "1,601 resources in this cluster, more than the map draws at once (1,500), so 2 of 3 namespaces are shown. Pick more in the namespace filter.",
    );
  });

  it("dismisses the limit note", () => {
    const dismiss = vi.fn();
    render(<MapLimitNote text="Over the cap." onDismiss={dismiss} />);
    const note = screen.getByTestId("map-limit-note");
    expect(note.getAttribute("role")).toBe("note");
    expect(note.textContent).toBe("Over the cap.");
    fireEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(dismiss).toHaveBeenCalledOnce();
  });

  it("offers the largest namespaces and the bulk kinds to hide", () => {
    const hide = vi.fn();
    const kinds = vi.fn();
    render(
      <TooManyChoices
        shares={[
          { namespace: "shop", count: 1200 },
          { namespace: "edge", count: 1 },
        ]}
        onHideNamespace={hide}
        kinds={{ label: "Hide Pods and ReplicaSets", onHide: kinds }}
      />,
    );
    const list = screen.getByRole("list", {
      name: "Namespaces with the most resources",
    });
    expect(
      [...list.querySelectorAll("li")].map((li) => li.textContent),
    ).toEqual(["shop1,200 resourcesHide", "edge1 resourceHide"]);
    fireEvent.click(screen.getByRole("button", { name: "Hide shop" }));
    expect(hide).toHaveBeenCalledWith("shop");
    fireEvent.click(screen.getByTestId("map-too-many-kinds"));
    expect(kinds).toHaveBeenCalledOnce();
    expect(screen.queryByTestId("map-too-many-hint")).toBeNull();
    expect(screen.getByTestId("map-too-many-kinds").textContent).toBe(
      "Hide Pods and ReplicaSets",
    );
  });

  it("offers no Hide for the one namespace shown, nor kinds that are absent", () => {
    render(
      <TooManyChoices
        shares={[{ namespace: "shop", count: 1600 }]}
        onHideNamespace={null}
        kinds={null}
      />,
    );
    expect(screen.queryByRole("button")).toBeNull();
    expect(screen.getByTestId("map-too-many-namespaces").textContent).toBe(
      "shop1,600 resources",
    );
    // With nothing to press, it says where to draw less.
    expect(screen.getByTestId("map-too-many-hint").textContent).toBe(
      "Hide some kinds in the kind filter to draw the map.",
    );
  });
});
