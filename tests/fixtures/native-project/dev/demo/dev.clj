(ns demo.dev
  (:require [demo.calculator :as math]
            [demo.extra :as extra]))

(defn score [value]
  (let [plus (math/make-adder 2)]
    (extra/transform (plus value))))
