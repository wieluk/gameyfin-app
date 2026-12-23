import { Alert } from "@/components/Alert";
import { Button } from "@/components/ui";
import { backend } from "@/lib/backend";
import { useServerVersion, useStatus } from "@/lib/queries";
import { useAction } from "@/lib/useAction";
import { Facts, Row, Section } from "./controls";
import { DeviceNameField } from "./saves";

/** How long each kind of sign-in lasts. */
const LOGINS: Record<string, string> = {
  "device-token": "Device token, kept until you sign out",
  "api-key": "API key, kept until you sign out",
  session: "Browser session, ends when the server's session expires",
};

export function AccountSection({ onSignedOut }: { onSignedOut: () => void }) {
  const status = useStatus();
  const serverVersion = useServerVersion();
  const signOut = useAction();

  // Offline still has a valid session, so it must not read as signed out.
  const connection = status.data?.offline
    ? { value: "Offline, showing your cached library", tone: "bad" as const }
    : status.data?.authenticated
      ? { value: "Connected", tone: "good" as const }
      : { value: "Disconnected", tone: "bad" as const };

  return (
    <Section title="Server and sign-in" help="account">
      <Facts>
        <Row label="Server" value={status.data?.serverUrl ?? "Not configured"} />
        {/* Absent on servers that do not report it, where a row would only raise questions. */}
        {serverVersion.data && <Row label="Server version" value={serverVersion.data} />}
        <Row label="Signed in as" value={status.data?.username ?? "Not signed in"} />
        <Row label="Status" value={connection.value} tone={connection.tone} />
        <Row label="Sign-in" value={LOGINS[status.data?.login ?? ""] ?? "None stored"} />
      </Facts>
      <DeviceNameField />
      <div>
        <Button
          variant="destructive"
          disabled={signOut.busy}
          onClick={() =>
            void signOut.run(async () => {
              await backend.signOut();
              onSignedOut();
            })
          }
        >
          Sign out
        </Button>
      </div>
      {signOut.error && <Alert>{signOut.error}</Alert>}
    </Section>
  );
}
