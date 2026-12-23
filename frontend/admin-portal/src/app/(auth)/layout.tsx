import type { ReactNode } from "react";

export default function AuthLayout({ children }: { children: ReactNode }) {
  return (
    <main className="mx-auto flex min-h-screen max-w-md flex-col justify-center px-4 py-10">
      <p className="mb-4 text-lg font-semibold">
        ResellerMail <span className="badge badge-outline ml-2">Admin</span>
      </p>
      <div className="space-y-5 rounded-box border border-base-300 bg-base-100 p-6 sm:p-8">
        {children}
      </div>
    </main>
  );
}
