import type { PropsWithChildren } from "react";
import { MotionConfig } from "framer-motion";

export function MotionPreferences({ children }: PropsWithChildren) {
  return <MotionConfig reducedMotion="user">{children}</MotionConfig>;
}
