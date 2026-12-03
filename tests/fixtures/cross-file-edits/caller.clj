(ns caller (:require [provider :as p]))

(defn use-value {:t/sig '[:-> number?]} []
  (p/read-value 42))
