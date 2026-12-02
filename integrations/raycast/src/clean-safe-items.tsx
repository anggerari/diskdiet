import { Alert, confirmAlert, showHUD, showToast, Toast } from "@raycast/api";
import { bytes, run } from "./diskdiet";

type Scan = { auto_reclaimable: number };

export default async function Command() {
  const toast = await showToast({ style: Toast.Style.Animated, title: "Looking for safe items…" });
  try {
    const scan = JSON.parse(await run(["scan", "--json", "--no-projects"])) as Scan;
    toast.hide();
    if (scan.auto_reclaimable === 0) {
      await showHUD("Nothing is safe to clean right now");
      return;
    }
    const ok = await confirmAlert({
      title: `Move ${bytes(scan.auto_reclaimable)} to the Trash?`,
      message: "Caches and other items diskdiet removes on its own (`diskdiet clean --yes --trash`). Undo with `diskdiet undo`.",
      primaryAction: { title: "Clean", style: Alert.ActionStyle.Destructive },
    });
    if (!ok) return;
    await showToast({ style: Toast.Style.Animated, title: "Cleaning…" });
    const out = await run(["clean", "--yes", "--trash", "--no-projects"]);
    const line = out.split("\n").find((l) => l.includes("Moved") || l.includes("freed")) ?? "Done";
    await showHUD(line.trim());
  } catch (e) {
    await showToast({ style: Toast.Style.Failure, title: "diskdiet failed", message: String(e) });
  }
}
