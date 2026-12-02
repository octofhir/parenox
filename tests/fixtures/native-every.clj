(ns portable.every)

(defn observed [value]
  (prn [:seen value])
  value)

(prn [:false (every? observed '(0 [] false :unreached))])
(prn [:nil (every? observed [0 nil :unreached])])
(prn [:empty (every? observed nil) (every? observed '())
      (every? observed []) (every? observed {})])

(defn entries-ok? [values]
  (every? (fn [entry]
            (prn [:entry (key entry) (val entry)])
            (val entry))
          values))

(prn [:map (entries-ok? {:zero 0 :vector [] :stop nil :unreached 1})])

(defn call-predicate [quantify predicate xs]
  (quantify predicate xs))

(prn [:indirect (call-predicate clojure.core/every? observed [0 []])])
(prn [:reduced-is-truthy (every? (fn [_] (reduced false)) [1])])
