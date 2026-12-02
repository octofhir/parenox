(ns demo.extra
  (:require [demo.shared :as shared]))

(defn transform [value] (shared/twice value))
