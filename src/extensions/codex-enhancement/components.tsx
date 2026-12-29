import type { SelectHTMLAttributes } from "react";
import { fieldClass } from "@/components/ui/input";
import { cn } from "@/lib/utils";

/** 表单统一复用官方输入控件的焦点、主题与禁用样式。 */
export function Select(props: SelectHTMLAttributes<HTMLSelectElement>) {
  return (
    <select
      {...props}
      className={cn(fieldClass, "h-control min-w-0 py-1", props.className)}
    />
  );
}
