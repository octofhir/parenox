(ns demo.shared)

(defn twice [value] (* value #?(:clj 2 :default 100)))
