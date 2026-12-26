import { clsx, type ClassValue } from "clsx";
import { twMerge } from "tailwind-merge";

/** Classes without what a later one replaces. */
export const cn = (...classes: ClassValue[]) => twMerge(clsx(classes));
