import { Icon, MenuBarExtra, open, launchCommand, LaunchType } from "@raycast/api";
import { usePromise } from "@raycast/utils";
import { bytes, run } from "./diskdiet";

type Scan = { free_space: number | null; reclaimable: number; auto_reclaimable: number };

/** Free space and what could go, from `diskdiet scan --json`. Caches and Docker only, so it's quick. */
async function load(): Promise<{ scan: Scan; trend?: string }> {
  const scan = JSON.parse(await run(["scan", "--json", "--no-projects"])) as Scan;
  const stats = await run(["stats"]).catch(() => "");
  const trend = stats
    .split("\n")
    .find((l) => l.trim().startsWith("Trend:"))
    ?.replace("Trend:", "")
    .trim();
  return { scan, trend };
}

export default function Command() {
  const { data, isLoading, error } = usePromise(load);
  const free = data?.scan.free_space;
  return (
    <MenuBarExtra icon={Icon.HardDrive} title={free != null ? bytes(free) : undefined} isLoading={isLoading}>
      {error && <MenuBarExtra.Item title={error.message} />}
      {data && (
        <>
          <MenuBarExtra.Item title={`Free: ${free != null ? bytes(free) : "?"}`} />
          <MenuBarExtra.Item title={`Reclaimable: ${bytes(data.scan.reclaimable)}`} />
          <MenuBarExtra.Item title={`Safe to clean now: ${bytes(data.scan.auto_reclaimable)}`} />
          {data.trend && <MenuBarExtra.Item title={`Trend: ${data.trend}`} />}
        </>
      )}
      <MenuBarExtra.Section>
        <MenuBarExtra.Item
          title="Clean Safe Items…"
          icon={Icon.Trash}
          onAction={() => launchCommand({ name: "clean-safe-items", type: LaunchType.UserInitiated })}
        />
        <MenuBarExtra.Item title="Open Disk Diet" icon={Icon.AppWindow} onAction={() => open("/Applications/Disk Diet.app")} />
      </MenuBarExtra.Section>
    </MenuBarExtra>
  );
}
